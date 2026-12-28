//! Hand-rolled binary codec: LEB128 varints, little-endian fixed ints and
//! length-prefixed bytes. No serde on the hot path, no panics on bad input.

use crate::error::CodecError;

/// Longest LEB128 encoding of a `u64`.
const MAX_VARINT_LEN: usize = 10;
const CONTINUATION_BIT: u8 = 0x80;
const PAYLOAD_MASK: u8 = 0x7f;
const VARINT_PAYLOAD_BITS: u32 = 7;

/// Append `value` as a LEB128 varint.
pub fn put_varint(buf: &mut Vec<u8>, mut value: u64) {
    while value >= u64::from(CONTINUATION_BIT) {
        buf.push((value as u8 & PAYLOAD_MASK) | CONTINUATION_BIT);
        value >>= VARINT_PAYLOAD_BITS;
    }
    buf.push(value as u8);
}

/// Append a varint length followed by the bytes.
pub fn put_bytes(buf: &mut Vec<u8>, bytes: &[u8]) {
    put_varint(buf, bytes.len() as u64);
    buf.extend_from_slice(bytes);
}

/// Append an `f64` as 8 little-endian bytes.
pub fn put_f64(buf: &mut Vec<u8>, value: f64) {
    buf.extend_from_slice(&value.to_le_bytes());
}

/// Bounds-checked cursor over encoded bytes.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    /// Start reading `data`.
    #[must_use]
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    /// Bytes not yet consumed.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.data.len()
    }

    fn take(&mut self, len: usize, what: &'static str) -> Result<&'a [u8], CodecError> {
        if len > self.data.len() {
            return Err(CodecError::Truncated { what });
        }
        let (head, tail) = self.data.split_at(len);
        self.data = tail;
        Ok(head)
    }

    /// Read one byte.
    pub fn u8(&mut self, what: &'static str) -> Result<u8, CodecError> {
        Ok(self.take(1, what)?[0])
    }

    /// Read a LEB128 varint as `u64`.
    pub fn varint(&mut self, what: &'static str) -> Result<u64, CodecError> {
        let mut value = 0u64;
        for index in 0..MAX_VARINT_LEN {
            let byte = self.u8(what)?;
            let payload = u64::from(byte & PAYLOAD_MASK);
            let shift = VARINT_PAYLOAD_BITS * index as u32;
            if index == MAX_VARINT_LEN - 1 && payload > 1 {
                return Err(CodecError::VarintOverflow);
            }
            value |= payload << shift;
            if byte & CONTINUATION_BIT == 0 {
                return Ok(value);
            }
        }
        Err(CodecError::VarintOverflow)
    }

    /// Read a varint that must fit in `u32`.
    pub fn varint_u32(&mut self, what: &'static str) -> Result<u32, CodecError> {
        u32::try_from(self.varint(what)?).map_err(|_| CodecError::VarintOverflow)
    }

    /// Read a length-prefixed byte string (borrowed).
    pub fn bytes(&mut self, what: &'static str) -> Result<&'a [u8], CodecError> {
        let len = usize::try_from(self.varint(what)?).map_err(|_| CodecError::VarintOverflow)?;
        self.take(len, what)
    }

    /// Read exactly `N` raw bytes.
    pub fn array<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N], CodecError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N, what)?);
        Ok(out)
    }

    /// Read an `f64` stored as 8 little-endian bytes.
    pub fn f64(&mut self, what: &'static str) -> Result<f64, CodecError> {
        Ok(f64::from_le_bytes(self.array::<8>(what)?))
    }

    /// Read a bool stored as one byte (`0` or `1`).
    pub fn bool(&mut self, what: &'static str) -> Result<bool, CodecError> {
        match self.u8(what)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CodecError::InvalidValue("bool byte is neither 0 nor 1")),
        }
    }

    /// Read an element count and verify the rest of the input can hold that
    /// many elements of at least `min_item_len` bytes, so a corrupt count can
    /// never trigger a huge allocation.
    pub fn count(&mut self, min_item_len: usize, what: &'static str) -> Result<usize, CodecError> {
        let count = usize::try_from(self.varint(what)?).map_err(|_| CodecError::VarintOverflow)?;
        let needed = count
            .checked_mul(min_item_len)
            .ok_or(CodecError::InvalidValue("element count overflows"))?;
        if needed > self.data.len() {
            return Err(CodecError::InvalidValue(
                "element count exceeds remaining input",
            ));
        }
        Ok(count)
    }

    /// Fail unless the input is fully consumed.
    pub fn finish(self) -> Result<(), CodecError> {
        match self.data.len() {
            0 => Ok(()),
            extra => Err(CodecError::TrailingBytes(extra)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn varint_roundtrips(value in any::<u64>()) {
            let mut buf = Vec::new();
            put_varint(&mut buf, value);
            let mut reader = Reader::new(&buf);
            prop_assert_eq!(reader.varint("v").unwrap(), value);
            prop_assert!(reader.finish().is_ok());
        }

        #[test]
        fn bytes_roundtrip(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            let mut buf = Vec::new();
            put_bytes(&mut buf, &data);
            let mut reader = Reader::new(&buf);
            prop_assert_eq!(reader.bytes("b").unwrap(), &data[..]);
        }

        #[test]
        fn reader_never_panics_on_garbage(data in proptest::collection::vec(any::<u8>(), 0..64)) {
            let mut reader = Reader::new(&data);
            let _ = reader.varint("a");
            let _ = reader.bytes("b");
            let _ = reader.count(4, "c");
            let _ = reader.f64("d");
        }
    }

    #[test]
    fn varint_rejects_eleven_byte_encoding() {
        let data = [0xffu8; 11];
        assert_eq!(
            Reader::new(&data).varint("v"),
            Err(CodecError::VarintOverflow)
        );
    }

    #[test]
    fn varint_rejects_tenth_byte_overflow() {
        let mut data = vec![0xffu8; 9];
        data.push(0x02);
        assert_eq!(
            Reader::new(&data).varint("v"),
            Err(CodecError::VarintOverflow)
        );
    }

    #[test]
    fn varint_u32_rejects_wide_values() {
        let mut buf = Vec::new();
        put_varint(&mut buf, u64::from(u32::MAX) + 1);
        assert_eq!(
            Reader::new(&buf).varint_u32("v"),
            Err(CodecError::VarintOverflow)
        );
    }

    #[test]
    fn truncated_bytes_report_the_field() {
        let mut buf = Vec::new();
        put_varint(&mut buf, 10);
        buf.extend_from_slice(&[1, 2, 3]);
        assert_eq!(
            Reader::new(&buf).bytes("payload"),
            Err(CodecError::Truncated { what: "payload" })
        );
    }

    #[test]
    fn count_rejects_more_elements_than_input_can_hold() {
        let mut buf = Vec::new();
        put_varint(&mut buf, 1_000_000);
        assert!(matches!(
            Reader::new(&buf).count(1, "n"),
            Err(CodecError::InvalidValue(_))
        ));
    }

    #[test]
    fn bool_rejects_other_bytes() {
        assert!(Reader::new(&[2]).bool("b").is_err());
    }

    #[test]
    fn finish_reports_trailing_bytes() {
        let mut reader = Reader::new(&[1, 2]);
        reader.u8("x").unwrap();
        assert_eq!(reader.finish(), Err(CodecError::TrailingBytes(1)));
    }
}
