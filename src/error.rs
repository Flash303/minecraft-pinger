use hickory_resolver::net::NetError;
use std::net::IpAddr;
use std::string::FromUtf8Error;
use thiserror::Error;
use tokio::time::error::Elapsed;

#[derive(Debug, Error)]
pub enum PingError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Global ping timeout for {0}")]
    Timeout(#[from] Elapsed),

    #[error("Connection refused")]
    ConnectionRefused,

    #[error("Failed to send packet")]
    SendPacket,

    #[error("Failed to read packet: {0}")]
    ReadPacket(&'static str),

    #[error("Invalid UTF-8: {0}")]
    Utf8Error(#[from] FromUtf8Error),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("DNS parse error: {0}")]
    DnsParse(#[source] NetError),

    #[error("DNS IP not found")]
    DnsIpNotFound,

    #[error("Address parse error: {0}")]
    AddressParse(#[source] NetError),

    #[error("Failed to parse response")]
    ParseResponse,

    #[error("Initialization error: {0}")]
    Init(String),

    #[error("Endpoint blocked by IP filter: {0:?}")]
    BlockedEndpoint(Vec<IpAddr>),

    #[error("Invalid handshake host input: {0}")]
    InvalidHostInput(&'static str),

    #[error("Handshake host exceeds 1024 bytes (got {len} bytes)")]
    HandshakeHostTooLong { len: usize },

    #[error("Invalid connection property key: {0}")]
    InvalidConnectionProperty(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_messages_name_the_culprit() {
        let blocked = PingError::BlockedEndpoint(vec!["10.0.0.1".parse().unwrap()]);
        assert_eq!(
            blocked.to_string(),
            "Endpoint blocked by IP filter: [10.0.0.1]"
        );

        let too_long = PingError::HandshakeHostTooLong { len: 1025 };
        assert_eq!(
            too_long.to_string(),
            "Handshake host exceeds 1024 bytes (got 1025 bytes)"
        );

        let property = PingError::InvalidConnectionProperty("_admin".to_string());
        assert_eq!(
            property.to_string(),
            "Invalid connection property key: _admin"
        );
    }
}
