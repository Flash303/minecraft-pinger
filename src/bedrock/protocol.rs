use crate::bedrock::model::BedrockPing;
use crate::error::PingError;
use bytes::{BufMut, BytesMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const UNCONNECTED_PING_ID: u8 = 0x01;
const MAGIC: u128 = 0x00ffff00fefefefefdfdfdfd12345678;

const PACKET_ID_LEN: usize = 1;
const TIMESTAMP_LEN: usize = 8;
const GUID_LEN: usize = 8;
const MAGIC_LEN: usize = 16;
const PING_LEN: usize = PACKET_ID_LEN + TIMESTAMP_LEN + MAGIC_LEN + GUID_LEN;
const PONG_HEADER_LEN: usize = PACKET_ID_LEN + TIMESTAMP_LEN + GUID_LEN + MAGIC_LEN;

static NEXT_CLIENT_GUID: AtomicU64 = AtomicU64::new(0);

pub(crate) fn build_ping() -> Result<BytesMut, PingError> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| PingError::Init("SystemTime before UNIX_EPOCH".into()))?
        .as_millis() as u64;

    let mut ping = BytesMut::with_capacity(PING_LEN);
    ping.put_u8(UNCONNECTED_PING_ID);
    ping.put_u64(timestamp);
    ping.put_u128(MAGIC);
    ping.put_u64(NEXT_CLIENT_GUID.fetch_add(1, Ordering::Relaxed));
    Ok(ping)
}

pub(crate) fn parse_pong(pong: &[u8]) -> Result<BedrockPing, PingError> {
    let too_short = || PingError::ReadPacket("pong too short");

    let body = pong.get(PONG_HEADER_LEN..).ok_or_else(too_short)?;
    let (length, body) = body.split_first_chunk().ok_or_else(too_short)?;
    let length = u16::from_be_bytes(*length) as usize;
    let status = body.get(..length).ok_or_else(too_short)?;

    std::str::from_utf8(status)
        .map_err(|_| PingError::ReadPacket("invalid utf-8"))?
        .parse()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_STATUS: &str =
        "MCPE;Test Server;589;1.20.0;10;20;1234567890;world;Survival;1;19132;123";

    fn pong(announced_length: usize, status: &[u8]) -> Vec<u8> {
        let mut pong = vec![0x1C];
        pong.extend([0; TIMESTAMP_LEN + GUID_LEN]);
        pong.extend(MAGIC.to_be_bytes());
        pong.extend((announced_length as u16).to_be_bytes());
        pong.extend(status);
        pong
    }

    #[test]
    fn test_build_ping() {
        let ping = build_ping().unwrap();
        assert_eq!(ping.len(), PING_LEN);
        assert_eq!(ping[0], 0x01);
        assert_eq!(ping[9..25], MAGIC.to_be_bytes());
    }

    #[test]
    fn test_build_ping_uses_a_new_guid_each_time() {
        let first = build_ping().unwrap();
        let second = build_ping().unwrap();
        assert_ne!(first[25..], second[25..]);
    }

    #[test]
    fn test_parse_pong() {
        let pong = pong(FULL_STATUS.len(), FULL_STATUS.as_bytes());
        let ping = parse_pong(&pong).unwrap();
        assert_eq!(ping.motd, "Test Server");
        assert_eq!(ping.unknown_val, Some(123));
    }

    #[test]
    fn test_parse_pong_ignores_trailing_bytes() {
        let mut pong = pong(FULL_STATUS.len(), FULL_STATUS.as_bytes());
        pong.extend(b"456");
        assert_eq!(parse_pong(&pong).unwrap().unknown_val, Some(123));
    }

    #[test]
    fn test_parse_pong_rejects_cut_pong() {
        let pong = pong(FULL_STATUS.len(), FULL_STATUS.as_bytes());
        for length in 0..pong.len() {
            assert!(
                matches!(
                    parse_pong(&pong[..length]),
                    Err(PingError::ReadPacket("pong too short"))
                ),
                "{length} bytes"
            );
        }
    }

    #[test]
    fn test_parse_pong_rejects_invalid_utf8() {
        assert!(matches!(
            parse_pong(&pong(4, &[0xFF; 4])),
            Err(PingError::ReadPacket("invalid utf-8"))
        ));
    }

    #[test]
    fn test_parse_pong_rejects_missing_fields() {
        let status = b"MCPE;Test;589";
        assert!(matches!(
            parse_pong(&pong(status.len(), status)),
            Err(PingError::ParseResponse)
        ));
    }
}
