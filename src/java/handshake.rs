//! 26.4 handshake host handling.
//!
//! Vanilla 26.4 extends the `intention` packet host field with URI-query-like
//! params (`host?key=value&flag`, empty values allowed without `=`) and an
//! `id@host` shorthand for `host?_id=id`. When the address comes from an SRV
//! record, the resolved name becomes primary and the typed address is
//! appended as `_o` (`host:port`).
//!
//! Codec is byte-compatible with vanilla (`java.net.URLEncoder`/`URLDecoder`,
//! UTF-8): `A-Za-z0-9 - _ . *` travel raw, space becomes `+`, everything
//! else is `%XX` (uppercase). `+` decodes back to space, `%` sequences
//! decode once, malformed `%` rejects the input.
//!
//! All functions here are pure (no I/O) and allocation-aware: the common
//! no-params case returns `Cow::Borrowed` without copying.

use std::borrow::Cow;

use log::debug;
use percent_encoding::percent_decode_str;

use crate::error::PingError;

pub(crate) const MAX_HANDSHAKE_HOST_LEN: usize = 1024; // 512 before 26.4

/// Connection id property, matched against `allowed-connection-ids`.
pub(crate) const ID_KEY: &str = "_id";
/// SRV origin property (`<typed host>:<typed port>`), auto-added on SRV hits.
pub(crate) const ORIGIN_KEY: &str = "_o";

const HEXD: &[u8; 16] = b"0123456789ABCDEF";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HostInput {
    pub base: String,
    pub params: Vec<(String, String)>,
}

/// Splits `id@host?query` into base + params.
///
/// Grammar (mirrors the vanilla client): query starts at the **last** `?`,
/// `id@` is only recognized before it (an `@` inside the query is data; the
/// id is stored **raw**, exactly as vanilla injects it into `_id` without
/// unescaping). `&` splits segments, the first `=` splits key/value, a
/// missing `=` means empty value. Keys and query values are percent-decoded
/// (`+` counts as space). Precedence: `?`-provided `_id` wins over `@`.
///
/// Fast path: no `?`/`@` means the input is returned verbatim as base
/// (zero validation, DNS stays authoritative — identical to pre-26.4).
pub(crate) fn parse_host_input(raw: &str) -> Result<HostInput, PingError> {
    if !raw.bytes().any(|b| b == b'?' || b == b'@') {
        return Ok(HostInput {
            base: raw.to_owned(),
            params: Vec::new(),
        });
    }

    let (before_query, query) = match raw.rfind('?') {
        Some(i) => (&raw[..i], Some(&raw[i + 1..])),
        None => (raw, None),
    };

    // `id@` shorthand only before the query; `@` inside the query is data.
    let (base_part, at_id) = match before_query.find('@') {
        Some(i) => {
            let (id, rest) = (&before_query[..i], &before_query[i + 1..]);
            if id.is_empty()
                || id
                    .bytes()
                    .any(|b| b == b'&' || b == b'=' || b <= b' ' || b == 0x7f)
            {
                return Err(PingError::InvalidHostInput("malformed id@host prefix"));
            }
            (rest, Some(id))
        }
        None => (before_query, None),
    };

    if base_part.is_empty() {
        return Err(PingError::InvalidHostInput("empty hostname"));
    }
    if base_part
        .bytes()
        .any(|b| b <= b' ' || b == 0x7f || matches!(b, b'@' | b'\\' | b'*'))
    {
        return Err(PingError::InvalidHostInput(
            "hostname contains an illegal character",
        ));
    }

    let mut params: Vec<(String, String)> = Vec::new();
    if let Some(q) = query {
        params.reserve(q.len().saturating_add(1) / 3);
        for segment in q.split('&') {
            if segment.is_empty() {
                continue;
            }
            let (raw_key, raw_value) = match segment.find('=') {
                Some(i) => (&segment[..i], &segment[i + 1..]),
                None => (segment, ""),
            };
            let key = decode_component(raw_key)?;
            if key.is_empty() {
                return Err(PingError::InvalidHostInput("empty param key"));
            }
            params.push((key, decode_component(raw_value)?));
        }
    }

    if let Some(id) = at_id {
        if params.iter().any(|(k, _)| k == ID_KEY) {
            debug!("handshake params: ?_id wins over id@ prefix, dropping @{id}");
        } else {
            // Stored raw like vanilla (no unescape): encoding happens once,
            // at build time.
            params.insert(0, (ID_KEY.to_owned(), id.to_owned()));
        }
    }

    Ok(HostInput {
        base: base_part.to_owned(),
        params,
    })
}

/// Vanilla `URLDecoder` semantics: `+` is space, `%XX` decodes once,
/// malformed `%` is an error (vanilla rejects the whole address).
#[inline]
fn decode_component(raw: &str) -> Result<String, PingError> {
    if !raw.bytes().any(|b| b == b'+' || b == b'%') {
        return Ok(raw.to_owned());
    }
    let unplussed: Cow<'_, str> = if raw.bytes().any(|b| b == b'+') {
        Cow::Owned(raw.replace('+', " "))
    } else {
        Cow::Borrowed(raw)
    };
    check_percent_escapes(&unplussed)?;
    percent_decode_str(&unplussed)
        .decode_utf8()
        .map(|cow| cow.into_owned())
        .map_err(|_| PingError::InvalidHostInput("invalid percent-encoding"))
}

/// Every `%` must be followed by two hex digits; vanilla throws otherwise.
#[inline]
fn check_percent_escapes(s: &str) -> Result<(), PingError> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err(PingError::InvalidHostInput("invalid percent-encoding"));
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// Renders `base` + vanilla-encoded params. Borrowed (zero-alloc) when
/// param-less.
pub(crate) fn build_handshake_host<'a>(
    base: &'a str,
    params: &'a [(String, String)],
) -> Cow<'a, str> {
    if params.is_empty() {
        return Cow::Borrowed(base);
    }
    let mut out = String::with_capacity(
        base.len()
            + params
                .iter()
                .map(|(k, v)| k.len() + v.len() + 2)
                .sum::<usize>()
            + 1,
    );
    out.push_str(base);
    out.push('?');
    for (i, (key, value)) in params.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        append_encoded(&mut out, key);
        if !value.is_empty() {
            out.push('=');
            append_encoded(&mut out, value);
        }
    }
    Cow::Owned(out)
}

/// One vanilla-`URLEncoder`-compatible component, appended chunk-free:
/// `A-Za-z0-9 - _ . *` raw, space as `+`, UTF-8 bytes as `%XX` (uppercase).
#[inline]
fn append_encoded(out: &mut String, s: &str) {
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEXD[(b >> 4) as usize] as char);
                out.push(HEXD[(b & 0xF) as usize] as char);
            }
        }
    }
}

/// Merges every param source into the final handshake host.
///
/// Source order on the wire: `ip` params, `set_hostname` params, builder
/// params, then auto `_o` last. `_id` is the exception: the highest-priority
/// source (builder > `set_hostname` > `ip`) wins and lower ones are dropped
/// (logged). A manually provided `_o` is kept as-is with a `debug!` note —
/// vanilla itself would overwrite it with the true origin, but a pinger
/// keeps the override for diagnostics; pass nothing manual for
/// vanilla-identical bytes.
///
/// `srv_base` is `Some` only on an SRV hit; without it no `_o` is added.
/// `original_port` is the caller-provided port used for the `_o` value.
/// When `send_srv_origin` is set, `_o` is appended on every SRV hit
/// (vanilla 26.4 parity). Builder keys starting with `_` (other than `_id`) are rejected here so
/// the infallible builder can stay `-> Self`.
pub(crate) fn finalize_handshake_host<'a>(
    ip: &'a HostInput,
    srv_base: Option<&'a str>,
    hostname: Option<&'a HostInput>,
    extra: &'a [(String, String)],
    send_srv_origin: bool,
    original_port: u16,
) -> Result<Cow<'a, str>, PingError> {
    let base: &'a str = match (&hostname, srv_base) {
        (Some(h), _) => h.base.as_str(),
        (None, Some(s)) => s,
        (None, None) => ip.base.as_str(),
    };

    for (key, _) in extra {
        if key != ID_KEY && key.starts_with('_') {
            return Err(PingError::InvalidConnectionProperty(key.clone()));
        }
    }

    let winner = winning_id(ip, hostname, extra);
    let host_params = hostname.map(|h| h.params.as_slice()).unwrap_or(&[]);
    let any_params = !ip.params.is_empty() || !host_params.is_empty() || !extra.is_empty();
    let any_origin = ip
        .params
        .iter()
        .chain(host_params)
        .chain(extra)
        .any(|(k, _)| k == ORIGIN_KEY);

    let auto_origin = send_srv_origin && srv_base.is_some() && !any_origin;
    if !any_params && !auto_origin {
        return Ok(Cow::Borrowed(base));
    }

    let mut merged: Vec<(String, String)> =
        Vec::with_capacity(ip.params.len() + host_params.len() + extra.len() + 1);

    // `true` once the winning `_id` has been emitted.
    let mut id_done = winner.is_none();
    let mut push_filtered = |params: &'a [(String, String)]| {
        for (k, v) in params {
            if k == ID_KEY {
                let is_winner =
                    !id_done && winner.is_some_and(|(wk, wv)| wk == k.as_str() && wv == v.as_str());
                if is_winner {
                    merged.push((k.clone(), v.clone()));
                    id_done = true;
                } else {
                    debug!("handshake params: dropping shadowed _id={v}");
                }
                continue;
            }
            merged.push((k.clone(), v.clone()));
        }
    };
    push_filtered(ip.params.as_slice());
    push_filtered(host_params);
    push_filtered(extra);

    if auto_origin {
        merged.push((
            ORIGIN_KEY.to_owned(),
            format!("{}:{original_port}", ip.base),
        ));
    }

    Ok(Cow::Owned(build_handshake_host(base, &merged).into_owned()))
}

/// Returns the winning `(key, value)` for `_id`, if any source provides one.
fn winning_id<'a>(
    ip: &'a HostInput,
    hostname: Option<&'a HostInput>,
    extra: &'a [(String, String)],
) -> Option<(&'a str, &'a str)> {
    if let Some((k, v)) = extra.iter().rev().find(|(k, _)| k == ID_KEY) {
        return Some((k.as_str(), v.as_str()));
    }
    if let Some(h) = hostname
        && let Some((k, v)) = h.params.iter().find(|(k, _)| k == ID_KEY)
    {
        return Some((k.as_str(), v.as_str()));
    }
    ip.params
        .iter()
        .find(|(k, _)| k == ID_KEY)
        .map(|(k, v)| (k.as_str(), v.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_plain_host_verbatim() {
        let input = parse_host_input("mc.example.com").unwrap();
        assert_eq!(input.base, "mc.example.com");
        assert!(input.params.is_empty());
    }

    #[test]
    fn test_parse_query_params() {
        let input = parse_host_input("mc.example.com?_id=alpha&region=eu").unwrap();
        assert_eq!(input.base, "mc.example.com");
        assert_eq!(
            input.params,
            vec![
                ("_id".to_string(), "alpha".to_string()),
                ("region".to_string(), "eu".to_string()),
            ]
        );
    }

    #[test]
    fn test_parse_empty_value_without_equals() {
        let input = parse_host_input("mc.example.com?flag&k=v").unwrap();
        assert_eq!(
            input.params,
            vec![
                ("flag".to_string(), String::new()),
                ("k".to_string(), "v".to_string()),
            ]
        );
    }

    #[test]
    fn test_parse_at_form() {
        let input = parse_host_input("alpha@mc.example.com").unwrap();
        assert_eq!(input.base, "mc.example.com");
        assert_eq!(input.params, vec![("_id".to_string(), "alpha".to_string())]);
    }

    #[test]
    fn test_parse_at_id_stored_raw_like_vanilla() {
        // Vanilla injects the `@`-part into `_id` without unescaping.
        let input = parse_host_input("a%20b@host").unwrap();
        assert_eq!(input.params, vec![("_id".to_string(), "a%20b".to_string())]);
        assert_eq!(
            build_handshake_host(&input.base, &input.params),
            "host?_id=a%2520b"
        );
    }

    #[test]
    fn test_parse_at_plus_query() {
        let input = parse_host_input("alpha@mc.example.com?region=eu").unwrap();
        assert_eq!(input.base, "mc.example.com");
        assert_eq!(
            input.params,
            vec![
                ("_id".to_string(), "alpha".to_string()),
                ("region".to_string(), "eu".to_string()),
            ]
        );
    }

    #[test]
    fn test_parse_query_id_wins_over_at() {
        let input = parse_host_input("aaa@mc.example.com?_id=bbb").unwrap();
        assert_eq!(input.params, vec![("_id".to_string(), "bbb".to_string())]);
    }

    #[test]
    fn test_parse_duplicate_keys_kept() {
        let input = parse_host_input("h?k=1&k=2").unwrap();
        assert_eq!(
            input.params,
            vec![
                ("k".to_string(), "1".to_string()),
                ("k".to_string(), "2".to_string()),
            ]
        );
    }

    #[test]
    fn test_parse_percent_decoded_plus_is_space() {
        let input = parse_host_input("h?region=eu%20west&a=b+c&sym=%26%3D").unwrap();
        assert_eq!(
            input.params,
            vec![
                ("region".to_string(), "eu west".to_string()),
                ("a".to_string(), "b c".to_string()),
                ("sym".to_string(), "&=".to_string()),
            ]
        );
    }

    #[test]
    fn test_parse_rejects_garbage() {
        assert!(parse_host_input("?k=v").is_err());
        assert!(parse_host_input("@host").is_err());
        assert!(parse_host_input("a b?k=v").is_err());
        assert!(parse_host_input("a@b@c?k=v").is_err());
        assert!(parse_host_input("h?%zz=v").is_err());
        assert!(parse_host_input("h?=v").is_err());
        assert!(parse_host_input("a&b@h").is_err());
        // Plain hosts stay verbatim: DNS remains authoritative (pre-26.4 errors).
        assert!(parse_host_input("a b.com").is_ok());
    }

    #[test]
    fn test_build_borrowed_without_params() {
        let out = build_handshake_host("mc.example.com", &[]);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, "mc.example.com");
    }

    #[test]
    fn test_build_vanilla_encoding() {
        // space -> `+`, `*` raw, `~`/`:`/`&`/`=`/`?` percent-encoded (uppercase).
        let params = vec![
            ("region".to_string(), "eu west".to_string()),
            ("flag".to_string(), String::new()),
            ("wild".to_string(), "a*b~c:d&e=f?g".to_string()),
        ];
        assert_eq!(
            build_handshake_host("h", &params),
            "h?region=eu+west&flag&wild=a*b%7Ec%3Ad%26e%3Df%3Fg"
        );
    }

    #[test]
    fn test_build_roundtrip() {
        let input = parse_host_input("h?region=eu+west&flag&wild=a*b%7E").unwrap();
        assert_eq!(
            build_handshake_host(&input.base, &input.params),
            "h?region=eu+west&flag&wild=a*b%7E"
        );
    }

    #[test]
    fn test_finalize_plain_borrowed() {
        let ip = parse_host_input("mc.example.com").unwrap();
        let out = finalize_handshake_host(&ip, None, None, &[], true, 25565).unwrap();
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, "mc.example.com");
    }

    #[test]
    fn test_finalize_srv_appends_origin() {
        let ip = parse_host_input("mc.example.com?_id=alpha").unwrap();
        let out =
            finalize_handshake_host(&ip, Some("vrai.host.fr"), None, &[], true, 25565).unwrap();
        assert_eq!(out, "vrai.host.fr?_id=alpha&_o=mc.example.com%3A25565");
    }

    #[test]
    fn test_finalize_no_origin_by_default() {
        // Fleet-proven: a bare ping stays byte-identical to legacy so
        // exact-match frontends keep routing it.
        let ip = parse_host_input("mc.example.com").unwrap();
        let out =
            finalize_handshake_host(&ip, Some("vrai.host.fr"), None, &[], false, 25565).unwrap();
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, "vrai.host.fr");
    }

    #[test]
    fn test_finalize_no_origin_by_default_even_with_params() {
        // Opt-in is explicit: params alone never trigger `_o`.
        let ip = parse_host_input("mc.example.com?_id=alpha").unwrap();
        let out =
            finalize_handshake_host(&ip, Some("vrai.host.fr"), None, &[], false, 25565).unwrap();
        assert_eq!(out, "vrai.host.fr?_id=alpha");

        let ip = parse_host_input("mc.example.com").unwrap();
        let extra = vec![("region".to_string(), "eu".to_string())];
        let out =
            finalize_handshake_host(&ip, Some("vrai.host.fr"), None, &extra, false, 25565).unwrap();
        assert_eq!(out, "vrai.host.fr?region=eu");
    }

    #[test]
    fn test_finalize_no_origin_without_srv() {
        let ip = parse_host_input("mc.example.com?_id=alpha").unwrap();
        let out = finalize_handshake_host(&ip, None, None, &[], true, 25565).unwrap();
        assert_eq!(out, "mc.example.com?_id=alpha");
    }

    #[test]
    fn test_finalize_origin_disabled() {
        let ip = parse_host_input("mc.example.com").unwrap();
        let out =
            finalize_handshake_host(&ip, Some("vrai.host.fr"), None, &[], false, 25565).unwrap();
        assert_eq!(out, "vrai.host.fr");
    }

    #[test]
    fn test_finalize_manual_origin_kept() {
        let ip = parse_host_input("mc.example.com?_o=keep").unwrap();
        let out =
            finalize_handshake_host(&ip, Some("vrai.host.fr"), None, &[], true, 25565).unwrap();
        assert_eq!(out, "vrai.host.fr?_o=keep");
    }

    #[test]
    fn test_finalize_builder_id_wins() {
        let ip = parse_host_input("a@mc.example.com").unwrap();
        let host = parse_host_input("h2?_id=fromhost").unwrap();
        let extra = vec![("_id".to_string(), "fromcfg".to_string())];
        let out = finalize_handshake_host(&ip, None, Some(&host), &extra, true, 25565).unwrap();
        assert_eq!(out, "h2?_id=fromcfg");
    }

    #[test]
    fn test_finalize_rejects_reserved_builder_key() {
        let ip = parse_host_input("mc.example.com").unwrap();
        let extra = vec![("_admin".to_string(), "x".to_string())];
        assert!(matches!(
            finalize_handshake_host(&ip, None, None, &extra, true, 25565),
            Err(PingError::InvalidConnectionProperty(_))
        ));
        // `_id` itself is allowed through the dedicated helper.
        let extra = vec![("_id".to_string(), "a".to_string())];
        assert!(finalize_handshake_host(&ip, None, None, &extra, true, 25565).is_ok());
    }

    #[test]
    fn test_finalize_merge_order() {
        let ip = parse_host_input("h?mode=hardcore").unwrap();
        let host = parse_host_input("override.local?_id=x").unwrap();
        let extra = vec![("region".to_string(), "eu".to_string())];
        let out = finalize_handshake_host(&ip, None, Some(&host), &extra, true, 25565).unwrap();
        assert_eq!(out, "override.local?mode=hardcore&_id=x&region=eu");
    }
}
