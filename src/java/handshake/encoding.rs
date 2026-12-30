//! Encoding of param keys and values, byte-compatible with vanilla
//! (`URLEncoder`/`URLDecoder`, UTF-8).

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

use crate::error::PingError;

/// Everything but `A-Za-z0-9 - _ . *` is escaped. The space is left out
/// because it becomes a `+`, not `%20`.
const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'*')
    .remove(b' ');

pub(super) fn encode(text: &str) -> String {
    utf8_percent_encode(text, ESCAPED)
        .to_string()
        .replace(' ', "+")
}

pub(super) fn decode(text: &str) -> Result<String, PingError> {
    let invalid = || PingError::InvalidHostInput("invalid percent-encoding");

    let spaced = text.replace('+', " ");
    if !has_valid_escapes(&spaced) {
        return Err(invalid());
    }
    percent_decode_str(&spaced)
        .decode_utf8()
        .map(|decoded| decoded.into_owned())
        .map_err(|_| invalid())
}

/// `percent_decode_str` keeps malformed escapes as is, vanilla rejects them.
fn has_valid_escapes(text: &str) -> bool {
    text.split('%').skip(1).all(|after_percent| {
        matches!(after_percent.as_bytes(), [a, b, ..] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode_like_vanilla() {
        assert_eq!(encode("eu west"), "eu+west");
        assert_eq!(encode("Az09-_.*"), "Az09-_.*");
        assert_eq!(encode("~:&=?+%"), "%7E%3A%26%3D%3F%2B%25");
        assert_eq!(encode("é"), "%C3%A9");
    }

    #[test]
    fn test_decode() {
        assert_eq!(decode("plain").unwrap(), "plain");
        assert_eq!(decode("eu%20west").unwrap(), "eu west");
        assert_eq!(decode("b+c").unwrap(), "b c");
        assert_eq!(decode("%26%3d").unwrap(), "&=");
        // Decoded once only.
        assert_eq!(decode("%2520").unwrap(), "%20");
    }

    #[test]
    fn test_decode_rejects_malformed_escapes() {
        for text in ["%", "%4", "%zz", "%%41", "a%4+", "%FF"] {
            assert!(decode(text).is_err(), "{text} should be rejected");
        }
    }
}
