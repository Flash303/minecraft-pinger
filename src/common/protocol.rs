use crate::error::PingError;
use bytes::{Buf, BufMut, BytesMut};

pub const NEXT_BYTE_MASK: u32 = 0xFFFFFF80;
pub const CONTINUATION_BIT: u8 = 0x80;
pub const DATA_MASK: u8 = 0x7F;
pub(crate) const MAX_VAR_INT_LEN: usize = 5;

pub(crate) fn write_var_int(buffer: &mut BytesMut, value: i32) {
    let mut remaining = value as u32;
    while remaining & NEXT_BYTE_MASK != 0 {
        buffer.put_u8((remaining as u8 & DATA_MASK) | CONTINUATION_BIT);
        remaining >>= 7;
    }
    buffer.put_u8(remaining as u8);
}

pub(crate) fn var_int_len(value: i32) -> usize {
    let mut remaining = value as u32;
    let mut length = 1;
    while remaining & NEXT_BYTE_MASK != 0 {
        remaining >>= 7;
        length += 1;
    }
    length
}

pub(crate) fn read_var_int(buffer: &mut impl Buf) -> Result<i32, PingError> {
    let mut value = 0;
    for byte_index in 0..MAX_VAR_INT_LEN {
        let byte = buffer
            .try_get_u8()
            .map_err(|_| PingError::ReadPacket("incomplete VarInt"))?;
        value |= ((byte & DATA_MASK) as i32) << (7 * byte_index);
        if byte & CONTINUATION_BIT == 0 {
            return Ok(value);
        }
    }
    Err(PingError::ReadPacket("VarInt longer than 5 bytes"))
}

pub(crate) fn write_string(buffer: &mut BytesMut, text: &str) {
    write_var_int(buffer, text.len() as i32);
    buffer.put_slice(text.as_bytes());
}

/// Takes the whole buffer, so that a big text is not copied. Only for the
/// last field of a packet.
pub(crate) fn read_last_string(buffer: &mut BytesMut) -> Result<String, PingError> {
    let length = read_var_int(buffer)? as usize;
    if buffer.len() < length {
        return Err(PingError::ReadPacket("string longer than its packet"));
    }
    buffer.truncate(length);
    let text = std::mem::take(buffer);
    Ok(String::from_utf8(text.into())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::BytesMut;

    #[test]
    fn test_var_int_multiple() {
        let mut buf = BytesMut::new();
        write_var_int(&mut buf, 1);
        write_var_int(&mut buf, 2);
        write_var_int(&mut buf, 3);
        let mut data = buf.freeze();
        assert_eq!(read_var_int(&mut data).unwrap(), 1);
        assert_eq!(read_var_int(&mut data).unwrap(), 2);
        assert_eq!(read_var_int(&mut data).unwrap(), 3);
    }

    #[test]
    fn test_write_string() {
        let mut buf = BytesMut::new();
        write_string(&mut buf, "hello");
        assert_eq!(read_last_string(&mut buf).unwrap(), "hello");
    }

    #[test]
    fn test_write_empty_string() {
        let mut buf = BytesMut::new();
        write_string(&mut buf, "");
        assert_eq!(read_last_string(&mut buf).unwrap(), "");
    }

    #[test]
    fn test_write_unicode_string() {
        let mut buf = BytesMut::new();
        write_string(&mut buf, "héllo 🌍");
        assert_eq!(read_last_string(&mut buf).unwrap(), "héllo 🌍");
    }

    #[test]
    fn test_var_int_encoding() {
        for (value, encoded) in [
            (0, &[0x00][..]),
            (127, &[0x7F]),
            (128, &[0x80, 0x01]),
            (25565, &[0xDD, 0xC7, 0x01]),
            (i32::MAX, &[0xFF, 0xFF, 0xFF, 0xFF, 0x07]),
            (-1, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
            (i32::MIN, &[0x80, 0x80, 0x80, 0x80, 0x08]),
        ] {
            let mut buf = BytesMut::new();
            write_var_int(&mut buf, value);
            assert_eq!(buf, encoded, "{value}");
            assert_eq!(var_int_len(value), encoded.len(), "{value}");
            assert_eq!(read_var_int(&mut buf).unwrap(), value);
        }
    }

    #[test]
    fn test_read_var_int_rejects_more_than_5_bytes() {
        let mut buf = BytesMut::new();
        for _ in 0..6 {
            buf.put_u8(0xFF);
        }
        buf.put_u8(0x01);
        let mut data = buf.freeze();
        let result = read_var_int(&mut data);
        assert!(result.is_err());
    }

    #[test]
    fn test_read_last_string_insufficient_data() {
        let mut buf = BytesMut::new();
        write_var_int(&mut buf, 10);
        buf.put_slice(b"hi");
        let result = read_last_string(&mut buf);
        assert!(result.is_err());
    }
}
