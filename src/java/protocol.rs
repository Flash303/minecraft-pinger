use crate::common::protocol::{
    CONTINUATION_BIT, MAX_VAR_INT_LEN, read_var_int, var_int_len, write_string, write_var_int,
};
use crate::error::PingError;
use bytes::{BufMut, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_PACKET_LEN: usize = 1 << 20;
const MAX_HANDSHAKE_HOST_LEN: usize = 1024;

const HANDSHAKE_PACKET_ID: u8 = 0x00;
const STATUS_REQUEST_PACKET_ID: u8 = 0x00;
const STATUS_STATE: i32 = 1;

const PACKET_ID_LEN: usize = 1;
const PORT_LEN: usize = 2;

pub(crate) struct Packet {
    pub id: i32,
    pub data: BytesMut,
}

/// Writes both packets in a single buffer, to allocate only once.
pub(crate) fn build_status_request(
    host: &str,
    port: u16,
    protocol_version: i32,
) -> Result<BytesMut, PingError> {
    if host.len() > MAX_HANDSHAKE_HOST_LEN {
        return Err(PingError::HandshakeHostTooLong { len: host.len() });
    }

    let handshake_len = PACKET_ID_LEN
        + var_int_len(protocol_version)
        + var_int_len(host.len() as i32)
        + host.len()
        + PORT_LEN
        + var_int_len(STATUS_STATE);

    let mut request = BytesMut::with_capacity(256);
    write_var_int(&mut request, handshake_len as i32);
    request.put_u8(HANDSHAKE_PACKET_ID);
    write_var_int(&mut request, protocol_version);
    write_string(&mut request, host);
    request.put_u16(port);
    write_var_int(&mut request, STATUS_STATE);

    write_packet(&mut request, &[STATUS_REQUEST_PACKET_ID]);
    Ok(request)
}

pub(crate) fn write_packet(buffer: &mut BytesMut, packet: &[u8]) {
    write_var_int(buffer, packet.len() as i32);
    buffer.put_slice(packet);
}

pub(crate) async fn read_packet(
    stream: &mut (impl AsyncRead + Unpin),
) -> Result<Packet, PingError> {
    let mut buffer = BytesMut::with_capacity(256);

    let length = loop {
        if let Some(length) = try_read_length(&mut buffer)? {
            break length;
        }
        read_more(stream, &mut buffer).await?;
    };

    buffer.reserve(length.saturating_sub(buffer.len()));
    while buffer.len() < length {
        read_more(stream, &mut buffer).await?;
    }
    buffer.truncate(length);

    let id = read_var_int(&mut buffer)?;
    Ok(Packet { id, data: buffer })
}

/// `None` while the length is not fully received.
fn try_read_length(buffer: &mut BytesMut) -> Result<Option<usize>, PingError> {
    let has_last_byte = buffer.iter().any(|byte| byte & CONTINUATION_BIT == 0);
    if !has_last_byte && buffer.len() < MAX_VAR_INT_LEN {
        return Ok(None);
    }

    match usize::try_from(read_var_int(buffer)?) {
        Ok(length) if length <= MAX_PACKET_LEN => Ok(Some(length)),
        _ => Err(PingError::ReadPacket("packet too big")),
    }
}

async fn read_more(
    stream: &mut (impl AsyncRead + Unpin),
    buffer: &mut BytesMut,
) -> Result<(), PingError> {
    match stream.read_buf(buffer).await? {
        0 => Err(PingError::ReadPacket("unexpected end of stream")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn test_build_status_request() {
        let request = build_status_request("mc.fr", 25565, 778).unwrap();
        let handshake = b"\x0c\x00\x8a\x06\x05mc.fr\x63\xdd\x01";
        let status_request = b"\x01\x00";
        assert_eq!(request, [&handshake[..], status_request].concat());
    }

    #[tokio::test]
    async fn test_build_status_request_announces_the_right_lengths() {
        for host_len in [0, 1, 117, 118, 127, 128, 250, MAX_HANDSHAKE_HOST_LEN] {
            for protocol_version in [-1, 0, 127, 128, 778] {
                let host = "a".repeat(host_len);
                let request = build_status_request(&host, 25565, protocol_version).unwrap();
                let (_, mut after_handshake) = request.split_at(request.len() - 2);
                assert_eq!(read_packet(&mut after_handshake).await.unwrap().id, 0);

                let handshake = read_packet(&mut &request[..]).await.unwrap();
                assert!(handshake.data.ends_with(b"\x63\xdd\x01"));
            }
        }
    }

    #[test]
    fn test_build_status_request_rejects_long_host() {
        let host = "a".repeat(MAX_HANDSHAKE_HOST_LEN + 1);
        assert!(matches!(
            build_status_request(&host, 25565, 778),
            Err(PingError::HandshakeHostTooLong { len: 1025 })
        ));
    }

    #[tokio::test]
    async fn test_read_packet_received_byte_by_byte() {
        let data = [7; 200];
        let mut bytes = BytesMut::new();
        write_packet(&mut bytes, &[&[0x05], &data[..]].concat());

        let (mut client, mut server) = tokio::io::duplex(1);
        tokio::spawn(async move { server.write_all(&bytes).await });

        let packet = read_packet(&mut client).await.unwrap();
        assert_eq!(packet.id, 0x05);
        assert_eq!(packet.data, &data[..]);
    }

    #[tokio::test]
    async fn test_read_packet_cut_short() {
        let mut stream = &[0x05, 0x00, 0x01][..];
        assert!(matches!(
            read_packet(&mut stream).await,
            Err(PingError::ReadPacket("unexpected end of stream"))
        ));
    }

    #[tokio::test]
    async fn test_read_packet_invalid_length() {
        let data = BytesMut::from(
            &[
                0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01,
            ][..],
        );
        let mut reader = &data[..];
        let result = read_packet(&mut reader).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_read_packet_too_big() {
        let data = BytesMut::from(&[0x81, 0x80, 0x40, 0x00][..]);
        let mut reader = &data[..];
        let result = read_packet(&mut reader).await;
        assert!(matches!(
            result,
            Err(PingError::ReadPacket("packet too big"))
        ));
    }

    #[tokio::test]
    async fn test_read_packet_negative_length() {
        let data = BytesMut::from(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F][..]);
        let mut reader = &data[..];
        let result = read_packet(&mut reader).await;
        assert!(matches!(
            result,
            Err(PingError::ReadPacket("packet too big"))
        ));
    }
}
