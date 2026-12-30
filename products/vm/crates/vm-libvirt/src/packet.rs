use crate::xdr::{Decoder, Encoder, XdrError};

pub(crate) const LENGTH_SIZE: usize = 4;
pub(crate) const HEADER_SIZE: usize = 24;
pub(crate) const MAX_BODY: usize = 33_554_432;
pub(crate) const MAX_STRING: usize = 4_194_304;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Call,
    Reply,
    Message,
}

impl Kind {
    fn code(self) -> i32 {
        match self {
            Self::Call => 0,
            Self::Reply => 1,
            Self::Message => 2,
        }
    }

    fn from_code(code: i32) -> Result<Self, XdrError> {
        Ok(match code {
            0 => Self::Call,
            1 => Self::Reply,
            2 => Self::Message,
            other => return Err(XdrError::InvalidVariant(other)),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    Error,
}

impl Status {
    fn code(self) -> i32 {
        match self {
            Self::Ok => 0,
            Self::Error => 1,
        }
    }

    fn from_code(code: i32) -> Result<Self, XdrError> {
        Ok(match code {
            0 => Self::Ok,
            1 => Self::Error,
            other => return Err(XdrError::InvalidVariant(other)),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) program: u32,
    pub(crate) version: u32,
    pub(crate) procedure: i32,
    pub(crate) kind: Kind,
    pub(crate) serial: u32,
    pub(crate) status: Status,
}

impl Header {
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, XdrError> {
        Ok(Self {
            program: decoder.u32()?,
            version: decoder.u32()?,
            procedure: decoder.i32()?,
            kind: Kind::from_code(decoder.i32()?)?,
            serial: decoder.u32()?,
            status: Status::from_code(decoder.i32()?)?,
        })
    }

    fn encode(&self, encoder: &mut Encoder) {
        encoder
            .u32(self.program)
            .u32(self.version)
            .i32(self.procedure)
            .i32(self.kind.code())
            .u32(self.serial)
            .i32(self.status.code());
    }
}

#[derive(Debug)]
pub(crate) struct Incoming {
    pub(crate) header: Header,
    pub(crate) payload: Vec<u8>,
}

#[derive(Debug, Default)]
pub(crate) struct Assembler {
    buffer: Vec<u8>,
    body: Option<usize>,
}

impl Assembler {
    pub(crate) fn wanted(&self) -> usize {
        self.body.unwrap_or(LENGTH_SIZE) - self.buffer.len()
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Option<Incoming>, XdrError> {
        self.buffer.extend_from_slice(bytes);
        if self.wanted() > 0 {
            return Ok(None);
        }
        if self.body.is_none() {
            self.body = Some(body_length(&self.buffer)?);
            self.buffer.clear();
            return Ok(None);
        }
        let mut payload = std::mem::take(self).buffer;
        let header = Header::decode(&mut Decoder::new(&payload))?;
        payload.drain(..HEADER_SIZE);
        Ok(Some(Incoming { header, payload }))
    }
}

fn body_length(bytes: &[u8]) -> Result<usize, XdrError> {
    let total = usize::try_from(Decoder::new(bytes).u32()?).unwrap_or(usize::MAX);
    if total < LENGTH_SIZE + HEADER_SIZE {
        return Err(XdrError::Truncated);
    }
    let length = total - LENGTH_SIZE;
    if length > MAX_BODY {
        return Err(XdrError::TooLong {
            length,
            limit: MAX_BODY,
        });
    }
    Ok(length)
}

pub(crate) fn encode(header: &Header, payload: &[u8]) -> Result<Vec<u8>, XdrError> {
    let body = HEADER_SIZE + payload.len();
    if body > MAX_BODY {
        return Err(XdrError::TooLong {
            length: body,
            limit: MAX_BODY,
        });
    }
    let mut encoder = Encoder::new();
    encoder.length(body + LENGTH_SIZE, MAX_BODY + LENGTH_SIZE)?;
    header.encode(&mut encoder);
    let mut bytes = encoder.finish();
    bytes.extend_from_slice(payload);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            program: 0x2000_8086,
            version: 1,
            procedure: 212,
            kind: Kind::Reply,
            serial: 9,
            status: Status::Ok,
        }
    }

    #[test]
    fn a_packet_arrives_byte_by_byte() {
        let bytes = encode(&header(), &[1, 2, 3, 4]).unwrap();
        assert_eq!(&bytes[..4], &32u32.to_be_bytes());
        let mut assembler = Assembler::default();
        for byte in &bytes[..bytes.len() - 1] {
            assert!(assembler.push(&[*byte]).unwrap().is_none());
        }
        assert_eq!(assembler.wanted(), 1);
        let packet = assembler.push(&bytes[bytes.len() - 1..]).unwrap().unwrap();
        assert_eq!(packet.header, header());
        assert_eq!(packet.payload, [1, 2, 3, 4]);
        assert_eq!(assembler.wanted(), LENGTH_SIZE);
    }

    #[test]
    fn a_promised_length_has_both_limits_and_reserves_no_memory() {
        let too_long = u32::try_from(MAX_BODY + LENGTH_SIZE + 1).unwrap();
        for (total, expected) in [
            (0, XdrError::Truncated),
            (27, XdrError::Truncated),
            (
                too_long,
                XdrError::TooLong {
                    length: MAX_BODY + 1,
                    limit: MAX_BODY,
                },
            ),
        ] {
            let outcome = Assembler::default().push(&u32::to_be_bytes(total));
            assert_eq!(outcome.err(), Some(expected));
        }
        let mut assembler = Assembler::default();
        let largest = too_long - 1;
        assert!(assembler.push(&largest.to_be_bytes()).unwrap().is_none());
        assert_eq!(assembler.wanted(), MAX_BODY);
        assert!(assembler.push(&[0; 8]).unwrap().is_none());
        assert!(assembler.buffer.capacity() < 64);
    }

    #[test]
    fn a_kind_or_a_status_this_client_never_asked_for_is_refused() {
        for (offset, code) in [(16, 3), (16, 5), (16, 77), (24, 2), (24, 77)] {
            let mut bytes = encode(&header(), &[]).unwrap();
            bytes[offset..offset + 4].copy_from_slice(&i32::to_be_bytes(code));
            let mut assembler = Assembler::default();
            assert!(assembler.push(&bytes[..4]).unwrap().is_none());
            assert_eq!(
                assembler.push(&bytes[4..]).err(),
                Some(XdrError::InvalidVariant(code))
            );
        }
    }
}
