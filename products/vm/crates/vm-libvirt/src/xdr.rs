use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum XdrError {
    #[error("input ends before the value does")]
    Truncated,
    #[error("length {length} is over the limit of {limit}")]
    TooLong { length: usize, limit: usize },
    #[error("{0} bytes are left after the last value")]
    TrailingBytes(usize),
    #[error("padding is not zero")]
    DirtyPadding,
    #[error("{0} is not a boolean")]
    InvalidBoolean(u32),
    #[error("{0} is not a known variant")]
    InvalidVariant(i32),
    #[error("string is not UTF-8")]
    InvalidUtf8,
    #[error("string contains a zero byte")]
    ZeroByte,
    #[error("counters inside the message disagree")]
    Inconsistent,
}

fn padding(length: usize) -> usize {
    (4 - length % 4) % 4
}

pub(crate) struct Decoder<'a> {
    input: &'a [u8],
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(input: &'a [u8]) -> Self {
        Self { input }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], XdrError> {
        let (head, tail) = self
            .input
            .split_at_checked(length)
            .ok_or(XdrError::Truncated)?;
        self.input = tail;
        Ok(head)
    }

    fn array_of<const N: usize>(&mut self) -> Result<[u8; N], XdrError> {
        self.take(N)?.try_into().map_err(|_| XdrError::Truncated)
    }

    fn skip_padding(&mut self, length: usize) -> Result<(), XdrError> {
        if self.take(padding(length))?.iter().any(|byte| *byte != 0) {
            return Err(XdrError::DirtyPadding);
        }
        Ok(())
    }

    pub(crate) fn u32(&mut self) -> Result<u32, XdrError> {
        self.array_of().map(u32::from_be_bytes)
    }

    pub(crate) fn i32(&mut self) -> Result<i32, XdrError> {
        self.array_of().map(i32::from_be_bytes)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, XdrError> {
        self.array_of().map(u64::from_be_bytes)
    }

    pub(crate) fn boolean(&mut self) -> Result<bool, XdrError> {
        match self.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(XdrError::InvalidBoolean(other)),
        }
    }

    pub(crate) fn fixed<const N: usize>(&mut self) -> Result<[u8; N], XdrError> {
        let bytes = self.array_of()?;
        self.skip_padding(N)?;
        Ok(bytes)
    }

    fn length(&mut self, limit: usize) -> Result<usize, XdrError> {
        let length = usize::try_from(self.u32()?).unwrap_or(usize::MAX);
        if length > limit {
            return Err(XdrError::TooLong { length, limit });
        }
        Ok(length)
    }

    pub(crate) fn opaque(&mut self, limit: usize) -> Result<&'a [u8], XdrError> {
        let length = self.length(limit)?;
        let bytes = self.take(length)?;
        self.skip_padding(length)?;
        Ok(bytes)
    }

    pub(crate) fn string(&mut self, limit: usize) -> Result<String, XdrError> {
        let bytes = self.opaque(limit)?;
        if bytes.contains(&0) {
            return Err(XdrError::ZeroByte);
        }
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| XdrError::InvalidUtf8)
    }

    pub(crate) fn optional<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, XdrError>,
    ) -> Result<Option<T>, XdrError> {
        if self.boolean()? {
            read(self).map(Some)
        } else {
            Ok(None)
        }
    }

    pub(crate) fn array<T>(
        &mut self,
        limit: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, XdrError>,
    ) -> Result<Vec<T>, XdrError> {
        let count = self.length(limit)?;
        if count > self.input.len() / 4 {
            return Err(XdrError::Truncated);
        }
        let mut items = Vec::new();
        for _ in 0..count {
            items.push(read(self)?);
        }
        Ok(items)
    }

    pub(crate) fn finish(self) -> Result<(), XdrError> {
        if self.input.is_empty() {
            Ok(())
        } else {
            Err(XdrError::TrailingBytes(self.input.len()))
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Encoder {
    output: Vec<u8>,
}

impl Encoder {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn u32(&mut self, value: u32) -> &mut Self {
        self.output.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn i32(&mut self, value: i32) -> &mut Self {
        self.output.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn u64(&mut self, value: u64) -> &mut Self {
        self.output.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn boolean(&mut self, value: bool) -> &mut Self {
        self.u32(u32::from(value))
    }

    pub(crate) fn fixed(&mut self, bytes: &[u8]) -> &mut Self {
        self.output.extend_from_slice(bytes);
        self.output
            .extend(std::iter::repeat_n(0, padding(bytes.len())));
        self
    }

    pub(crate) fn length(&mut self, length: usize, limit: usize) -> Result<&mut Self, XdrError> {
        match u32::try_from(length) {
            Ok(value) if length <= limit => Ok(self.u32(value)),
            _ => Err(XdrError::TooLong { length, limit }),
        }
    }

    pub(crate) fn string(&mut self, value: &str, limit: usize) -> Result<&mut Self, XdrError> {
        if value.as_bytes().contains(&0) {
            return Err(XdrError::ZeroByte);
        }
        self.length(value.len(), limit)?;
        Ok(self.fixed(value.as_bytes()))
    }

    pub(crate) fn optional_string(
        &mut self,
        value: Option<&str>,
        limit: usize,
    ) -> Result<&mut Self, XdrError> {
        self.boolean(value.is_some());
        match value {
            Some(value) => self.string(value, limit),
            None => Ok(self),
        }
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_survives_a_round_trip() {
        let mut encoder = Encoder::new();
        encoder
            .u32(7)
            .i32(-7)
            .u64(u64::MAX - 1)
            .boolean(true)
            .fixed(&[1, 2, 3]);
        encoder.string("été", 64).unwrap();
        encoder.optional_string(None, 64).unwrap();
        encoder.optional_string(Some("a"), 64).unwrap();
        let bytes = encoder.finish();
        assert_eq!(bytes.len() % 4, 0);

        let mut decoder = Decoder::new(&bytes);
        assert_eq!(decoder.u32(), Ok(7));
        assert_eq!(decoder.i32(), Ok(-7));
        assert_eq!(decoder.u64(), Ok(u64::MAX - 1));
        assert_eq!(decoder.boolean(), Ok(true));
        assert_eq!(decoder.fixed::<3>(), Ok([1, 2, 3]));
        assert_eq!(decoder.string(64).as_deref(), Ok("été"));
        assert_eq!(decoder.optional(|d| d.string(64)), Ok(None));
        assert_eq!(decoder.optional(|d| d.string(64)), Ok(Some("a".into())));
        assert_eq!(decoder.finish(), Ok(()));
    }

    #[test]
    fn a_length_is_checked_against_the_limit_and_the_input() {
        let huge = u32::MAX.to_be_bytes();
        assert_eq!(
            Decoder::new(&huge).string(16),
            Err(XdrError::TooLong {
                length: u32::MAX as usize,
                limit: 16
            })
        );
        assert_eq!(
            Decoder::new(&huge).opaque(usize::MAX),
            Err(XdrError::Truncated)
        );
        assert_eq!(
            Decoder::new(&huge).array(usize::MAX, |d| d.u32()),
            Err(XdrError::Truncated)
        );
        assert_eq!(
            Encoder::new().string("four", 3).err(),
            Some(XdrError::TooLong {
                length: 4,
                limit: 3
            })
        );
        let mut encoder = Encoder::new();
        encoder.string("four", 4).unwrap();
        let bytes = encoder.finish();
        assert_eq!(Decoder::new(&bytes).string(4).as_deref(), Ok("four"));
    }

    #[test]
    fn corrupted_values_are_refused() {
        assert_eq!(
            Decoder::new(&[0, 0, 0, 2]).boolean(),
            Err(XdrError::InvalidBoolean(2))
        );
        assert_eq!(
            Decoder::new(&[0, 0, 0, 1, b'a', 0, 0, 1]).string(8),
            Err(XdrError::DirtyPadding)
        );
        assert_eq!(
            Decoder::new(&[0, 0, 0, 1, 0xff, 0, 0, 0]).string(8),
            Err(XdrError::InvalidUtf8)
        );
        assert_eq!(
            Decoder::new(&[0, 0, 0, 2, b'a', 0, 0, 0]).string(8),
            Err(XdrError::ZeroByte)
        );
        assert_eq!(
            Encoder::new().string("a\0b", 8).err(),
            Some(XdrError::ZeroByte)
        );
        assert_eq!(
            Decoder::new(&[0; 5]).finish(),
            Err(XdrError::TrailingBytes(5))
        );
    }
}
