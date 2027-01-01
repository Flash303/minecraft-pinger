use std::borrow::Cow;

use super::ID_KEY;
use super::encoding::{decode, push_encoded};
use crate::error::PingError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandshakeHost<'a> {
    pub hostname: &'a str,
    pub params: Vec<(String, String)>,
}

impl<'a> HandshakeHost<'a> {
    pub fn verbatim(hostname: &'a str) -> Self {
        Self {
            hostname,
            params: Vec::new(),
        }
    }

    /// Same rules as the vanilla client: the params start at the last `?`, and
    /// the `id@` is not decoded. A host without params is not validated.
    pub fn parse(raw: &'a str) -> Result<Self, PingError> {
        if !raw.contains(['?', '@']) {
            return Ok(Self::verbatim(raw));
        }

        let (address, query) = raw.rsplit_once('?').unwrap_or((raw, ""));
        let (id, hostname) = match address.split_once('@') {
            Some((id, hostname)) => (Some(id), hostname),
            None => (None, address),
        };

        if id.is_some_and(|id| id.is_empty() || has_illegal_char(id, &['&', '='])) {
            return Err(PingError::InvalidHostInput("malformed id@host prefix"));
        }
        if hostname.is_empty() {
            return Err(PingError::InvalidHostInput("empty hostname"));
        }
        if has_illegal_char(hostname, &['@', '\\', '*']) {
            return Err(PingError::InvalidHostInput(
                "hostname contains an illegal character",
            ));
        }

        let mut params = Vec::new();
        if let Some(id) = id {
            params.push((ID_KEY.to_owned(), id.to_owned()));
        }
        params.extend(parse_query(query)?);

        Ok(Self { hostname, params })
    }

    /// Borrowed without params, so that a usual ping does not copy its host.
    pub fn encode(&self) -> Cow<'a, str> {
        if self.params.is_empty() {
            return Cow::Borrowed(self.hostname);
        }

        let mut encoded = self.hostname.to_owned();
        for (i, (key, value)) in self.params.iter().enumerate() {
            encoded.push(if i == 0 { '?' } else { '&' });
            push_encoded(&mut encoded, key);
            if !value.is_empty() {
                encoded.push('=');
                push_encoded(&mut encoded, value);
            }
        }
        Cow::Owned(encoded)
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

    fn parse(raw: &str) -> HandshakeHost<'_> {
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
        assert_eq!(parse("a b.com").hostname, "a b.com");
    }

    #[test]
    fn test_parse_query() {
        let host = parse("mc.example.com?_id=alpha&region=eu&flag");
        assert_eq!(host.hostname, "mc.example.com");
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
        assert_eq!(host.hostname, "mc.example.com");
        assert_eq!(host.params, params(&[("_id", "alpha"), ("region", "eu")]));
    }

    #[test]
    fn test_parse_id_prefix_is_not_decoded() {
        let host = parse("a%20b@host");
        assert_eq!(host.params, params(&[("_id", "a%20b")]));
        assert_eq!(host.encode(), "host?_id=a%2520b");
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
    fn test_encode_without_params_does_not_copy() {
        assert!(matches!(
            parse("mc.example.com").encode(),
            Cow::Borrowed("mc.example.com")
        ));
    }

    #[test]
    fn test_encode_roundtrip() {
        let raw = "h?region=eu+west&flag&wild=a*b%7E%3A";
        assert_eq!(parse(raw).encode(), raw);
    }
}
