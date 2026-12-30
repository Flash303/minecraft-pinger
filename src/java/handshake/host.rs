use std::fmt;

use super::ID_KEY;
use super::encoding::{decode, encode};
use crate::error::PingError;

/// A host and its ordered params, as in `mc.example.com?_id=alpha&region=eu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandshakeHost {
    pub base: String,
    pub params: Vec<(String, String)>,
}

impl HandshakeHost {
    /// Takes the whole text as the host, without looking for params.
    pub fn verbatim(raw: &str) -> Self {
        Self {
            base: raw.to_owned(),
            params: Vec::new(),
        }
    }

    /// Parses `id@host?key=value&flag` like the vanilla client: the query
    /// starts at the last `?`, and an `@` inside the query is plain data.
    ///
    /// Without `?` nor `@` the host is not validated: DNS decides, as it did
    /// before 26.4.
    pub fn parse(raw: &str) -> Result<Self, PingError> {
        if !raw.contains(['?', '@']) {
            return Ok(Self::verbatim(raw));
        }

        let (address, query) = raw.rsplit_once('?').unwrap_or((raw, ""));
        let (id, base) = match address.split_once('@') {
            Some((id, base)) => (Some(id), base),
            None => (None, address),
        };

        if id.is_some_and(|id| id.is_empty() || has_illegal_char(id, &['&', '='])) {
            return Err(PingError::InvalidHostInput("malformed id@host prefix"));
        }
        if base.is_empty() {
            return Err(PingError::InvalidHostInput("empty hostname"));
        }
        if has_illegal_char(base, &['@', '\\', '*']) {
            return Err(PingError::InvalidHostInput(
                "hostname contains an illegal character",
            ));
        }

        let mut params = Vec::new();
        if let Some(id) = id {
            // Not decoded: vanilla takes this one as is.
            params.push((ID_KEY.to_owned(), id.to_owned()));
        }
        params.extend(parse_query(query)?);

        Ok(Self {
            base: base.to_owned(),
            params,
        })
    }
}

/// Writes the host as sent to the server, params encoded.
impl fmt::Display for HandshakeHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.base)?;
        for (i, (key, value)) in self.params.iter().enumerate() {
            let separator = if i == 0 { '?' } else { '&' };
            write!(f, "{separator}{}", encode(key))?;
            if !value.is_empty() {
                write!(f, "={}", encode(value))?;
            }
        }
        Ok(())
    }
}

fn parse_query(query: &str) -> Result<Vec<(String, String)>, PingError> {
    let mut params = Vec::new();
    for segment in query.split('&').filter(|segment| !segment.is_empty()) {
        let (key, value) = segment.split_once('=').unwrap_or((segment, ""));
        let key = decode(key)?;
        if key.is_empty() {
            return Err(PingError::InvalidHostInput("empty param key"));
        }
        params.push((key, decode(value)?));
    }
    Ok(params)
}

fn has_illegal_char(text: &str, illegal: &[char]) -> bool {
    text.contains(|c: char| c == ' ' || c.is_ascii_control() || illegal.contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> HandshakeHost {
        HandshakeHost::parse(raw).unwrap()
    }

    fn params(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn test_parse_plain_host_is_verbatim() {
        assert_eq!(
            parse("mc.example.com"),
            HandshakeHost::verbatim("mc.example.com")
        );
        // Not validated here, DNS will reject it.
        assert_eq!(parse("a b.com").base, "a b.com");
    }

    #[test]
    fn test_parse_query() {
        let host = parse("mc.example.com?_id=alpha&region=eu&flag");
        assert_eq!(host.base, "mc.example.com");
        assert_eq!(
            host.params,
            params(&[("_id", "alpha"), ("region", "eu"), ("flag", "")])
        );
    }

    #[test]
    fn test_parse_query_keeps_duplicate_keys() {
        assert_eq!(parse("h?k=1&k=2").params, params(&[("k", "1"), ("k", "2")]));
    }

    #[test]
    fn test_parse_query_is_decoded() {
        assert_eq!(
            parse("h?region=eu%20west&a=b+c&sym=%26%3D").params,
            params(&[("region", "eu west"), ("a", "b c"), ("sym", "&=")])
        );
    }

    #[test]
    fn test_parse_id_prefix() {
        let host = parse("alpha@mc.example.com?region=eu");
        assert_eq!(host.base, "mc.example.com");
        assert_eq!(host.params, params(&[("_id", "alpha"), ("region", "eu")]));
    }

    #[test]
    fn test_parse_id_prefix_is_not_decoded() {
        let host = parse("a%20b@host");
        assert_eq!(host.params, params(&[("_id", "a%20b")]));
        assert_eq!(host.to_string(), "host?_id=a%2520b");
    }

    #[test]
    fn test_parse_rejects_garbage() {
        for raw in [
            "?k=v",
            "@host",
            "a b?k=v",
            "a@b@c?k=v",
            "h?%zz=v",
            "h?=v",
            "a&b@h",
        ] {
            assert!(
                HandshakeHost::parse(raw).is_err(),
                "{raw} should be rejected"
            );
        }
    }

    #[test]
    fn test_display_without_params() {
        assert_eq!(
            HandshakeHost::verbatim("mc.example.com").to_string(),
            "mc.example.com"
        );
    }

    #[test]
    fn test_display_roundtrip() {
        let raw = "h?region=eu+west&flag&wild=a*b%7E%3A";
        assert_eq!(parse(raw).to_string(), raw);
    }
}
