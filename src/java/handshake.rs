//! 26.4 handshake host handling.
//!
//! Vanilla 26.4 allows query-like params in the `intention` packet host
//! (`host?key=value&flag`, `id@host` shorthand for `host?_id=id`).
//! The codec below is byte-compatible with vanilla (`URLEncoder`/
//! `URLDecoder`, UTF-8): `A-Za-z0-9 - _ . *` stay raw, space becomes `+`,
//! the rest is uppercase `%XX`. Decoding is single-pass, `+` means space,
//! malformed `%` rejects the input.
//!
//! Everything here is pure (no I/O); the param-less fast path borrows
//! without allocating.

use std::borrow::Cow;

use log::debug;
use percent_encoding::percent_decode_str;

use crate::error::PingError;

// Vanilla 26.4 caps the intention host at 1024 bytes (was 255).
pub(crate) const MAX_HANDSHAKE_HOST_LEN: usize = 1024;

/// Connection id property, matched against `allowed-connection-ids`.
pub(crate) const ID_KEY: &str = "_id";
/// SRV origin property (`<typed host>:<typed port>`), auto-added on SRV hits.
pub(crate) const ORIGIN_KEY: &str = "_o";

const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

/// Handshake host split into its DNS-resolvable base and ordered params.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HostInput {
    pub base: String,
    pub params: Vec<(String, String)>,
}

/// Splits `id@host?query` into base + params, mirroring the vanilla client:
/// the query starts at the last `?`, `id@` only counts before it, segments
/// split on `&` / first `=`, a missing `=` means an empty value. Keys and
/// query values are percent-decoded; a `?`-provided `_id` wins over `@`;
/// the `@` id is kept raw (vanilla injects it unescaped).
///
/// No `?`/`@` means verbatim base with zero validation — DNS stays
/// authoritative, exactly like pre-26.4.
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
    if let Some(query_str) = query {
        params.reserve(query_str.len().saturating_add(1) / 3);
        for segment in query_str.split('&') {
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
            // Kept raw like vanilla; encoded once at build time.
            params.insert(0, (ID_KEY.to_owned(), id.to_owned()));
        }
    }

    Ok(HostInput {
        base: base_part.to_owned(),
        params,
    })
}

/// Percent-decodes one query component: `+` is space, `%XX` decodes once,
/// malformed `%` is an error.
#[inline]
fn decode_component(raw: &str) -> Result<String, PingError> {
    if !raw.bytes().any(|b| b == b'+' || b == b'%') {
        return Ok(raw.to_owned());
    }
    let plus_as_space: Cow<'_, str> = if raw.bytes().any(|b| b == b'+') {
        Cow::Owned(raw.replace('+', " "))
    } else {
        Cow::Borrowed(raw)
    };
    check_percent_escapes(&plus_as_space)?;
    percent_decode_str(&plus_as_space)
        .decode_utf8()
        .map(|cow| cow.into_owned())
        .map_err(|_| PingError::InvalidHostInput("invalid percent-encoding"))
}

/// Every `%` must be followed by two hex digits.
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

/// Renders `base` + encoded params; borrows when param-less.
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

/// Appends one encoded component: `A-Za-z0-9 - _ . *` raw, space as `+`,
/// UTF-8 bytes as uppercase `%XX`.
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
                out.push(HEX_DIGITS[(b >> 4) as usize] as char);
                out.push(HEX_DIGITS[(b & 0xF) as usize] as char);
            }
        }
    }
}

/// Builds the final handshake host from every param source.
///
/// Wire order: address params, forced-host params, builder params, then
/// auto `_o` last. `_id` is the exception: the highest-priority source
/// (builder > forced host > address) wins, shadowed copies are dropped. A
/// manual `_o` is always kept as-is, never overwritten. `_`-prefixed
/// builder keys (other than `_id`) are rejected here so the builder can
/// stay infallible.
pub(crate) fn finalize_handshake_host<'a>(
    address: &'a HostInput,
    srv_name: Option<&'a str>,
    forced_host: Option<&'a HostInput>,
    builder_params: &'a [(String, String)],
    send_srv_origin: bool,
    typed_port: u16,
) -> Result<Cow<'a, str>, PingError> {
    let base: &'a str = match (&forced_host, srv_name) {
        (Some(h), _) => h.base.as_str(),
        (None, Some(s)) => s,
        (None, None) => address.base.as_str(),
    };

    for (key, _) in builder_params {
        if key != ID_KEY && key.starts_with('_') {
            return Err(PingError::InvalidConnectionProperty(key.clone()));
        }
    }

    let winner = winning_id(address, forced_host, builder_params);
    let forced_params = forced_host.map(|h| h.params.as_slice()).unwrap_or(&[]);
    let any_params =
        !address.params.is_empty() || !forced_params.is_empty() || !builder_params.is_empty();
    let any_origin = address
        .params
        .iter()
        .chain(forced_params)
        .chain(builder_params)
        .any(|(k, _)| k == ORIGIN_KEY);

    // Off by default: some exact-match frontends reject any suffixed
    // host (fleet-proven), so plain pings keep the legacy wire shape.
    let auto_origin = send_srv_origin && srv_name.is_some() && !any_origin;
    if !any_params && !auto_origin {
        return Ok(Cow::Borrowed(base));
    }

    let mut merged: Vec<(String, String)> =
        Vec::with_capacity(address.params.len() + forced_params.len() + builder_params.len() + 1);
    let is_winner = |k: &str, v: &str| winner == Some((k, v));
    for params in [address.params.as_slice(), forced_params, builder_params] {
        merged.extend(
            params
                .iter()
                .filter(|(k, v)| *k != ID_KEY || is_winner(k, v))
                .cloned(),
        );
    }

    if auto_origin {
        merged.push((
            ORIGIN_KEY.to_owned(),
            format!("{}:{typed_port}", address.base),
        ));
    }

    Ok(Cow::Owned(build_handshake_host(base, &merged).into_owned()))
}

/// The winning `_id` value: builder first, then forced host, then address;
/// last occurrence wins within a source, mirroring vanilla.
fn winning_id<'a>(
    address: &'a HostInput,
    forced_host: Option<&'a HostInput>,
    builder_params: &'a [(String, String)],
) -> Option<(&'a str, &'a str)> {
    if let Some((k, v)) = builder_params.iter().rev().find(|(k, _)| k == ID_KEY) {
        return Some((k.as_str(), v.as_str()));
    }
    if let Some(h) = forced_host
        && let Some((k, v)) = h.params.iter().rev().find(|(k, _)| k == ID_KEY)
    {
        return Some((k.as_str(), v.as_str()));
    }
    address
        .params
        .iter()
        .rev()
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
