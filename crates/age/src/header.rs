use base64::Engine;
use ring::hmac;

use crate::Error;
use crate::crypto::{BASE64, FileKey, KEY_LEN, WRAPPED_LEN, derive};

// https://c2sp.org/age#header
const ORIGIN: &str = "age-encryption.org/";
const VERSION: &str = "v1";
const MARK: &str = "---";
const COLUMNS: usize = 64;
const MAX_LEN: usize = 64 * 1024;
const MAX_STANZAS: usize = 64;

pub(crate) struct Stanza {
    arguments: String,
    body: Vec<u8>,
}

pub(crate) struct Header {
    pub(crate) stanzas: Vec<Stanza>,
    signed: Vec<u8>,
    mac: [u8; KEY_LEN],
}

#[derive(Default)]
pub(crate) struct Reader {
    bytes: Vec<u8>,
    line: usize,
    body: Option<(String, String)>,
    stanzas: Vec<Stanza>,
}

impl Stanza {
    pub(crate) fn arguments(&self) -> Vec<&str> {
        self.arguments.split(' ').collect()
    }

    pub(crate) fn wrapped(&self) -> Result<&[u8; WRAPPED_LEN], Error> {
        self.body.as_slice().try_into().map_err(|_| Error::Header)
    }
}

impl Header {
    pub(crate) fn verify(&self, file_key: &FileKey) -> Result<(), Error> {
        hmac::verify(&mac_key(file_key), &self.signed, &self.mac).map_err(|_| Error::Header)
    }
}

impl Reader {
    pub(crate) fn take(&mut self, input: &mut &[u8]) -> Result<Option<Header>, Error> {
        while !input.is_empty() {
            let end = input.iter().position(|byte| *byte == b'\n');
            let wanted = end.map_or(input.len(), |at| at + 1);
            let taken = wanted.min(MAX_LEN - self.bytes.len());
            self.bytes.extend_from_slice(&input[..taken]);
            *input = &input[taken..];

            let start = self.bytes.len().min(ORIGIN.len());
            if self.bytes[..start] != ORIGIN.as_bytes()[..start] {
                return Err(Error::NotAge);
            }
            if taken < wanted {
                return Err(Error::Header);
            }
            if end.is_some()
                && let Some(header) = self.end_line()?
            {
                return Ok(Some(header));
            }
        }
        Ok(None)
    }

    fn end_line(&mut self) -> Result<Option<Header>, Error> {
        let start = std::mem::replace(&mut self.line, self.bytes.len());
        let line = std::str::from_utf8(&self.bytes[start..self.bytes.len() - 1])
            .map_err(|_| Error::Header)?;
        if start == 0 {
            check_version(line)?;
        } else if let Some((arguments, mut body)) = self.body.take() {
            if line.len() > COLUMNS {
                return Err(Error::Header);
            }
            body.push_str(line);
            if line.len() == COLUMNS {
                self.body = Some((arguments, body));
            } else {
                let body = BASE64.decode(body).map_err(|_| Error::Header)?;
                self.stanzas.push(Stanza { arguments, body });
            }
        } else if let Some(arguments) = line.strip_prefix("-> ") {
            if self.stanzas.len() == MAX_STANZAS || !arguments.split(' ').all(is_visible) {
                return Err(Error::Header);
            }
            self.body = Some((arguments.to_owned(), String::new()));
        } else if let Some(mac) = line.strip_prefix("--- ")
            && !self.stanzas.is_empty()
        {
            let mac = decode(mac)?;
            self.bytes.truncate(start + MARK.len());
            return Ok(Some(Header {
                stanzas: std::mem::take(&mut self.stanzas),
                signed: std::mem::take(&mut self.bytes),
                mac,
            }));
        } else {
            return Err(Error::Header);
        }
        Ok(None)
    }
}

pub(crate) fn write(arguments: &str, wrapped: &[u8; WRAPPED_LEN], file_key: &FileKey) -> Vec<u8> {
    let body = BASE64.encode(wrapped);
    let mut header = format!("{ORIGIN}{VERSION}\n-> {arguments}\n{body}\n{MARK}");
    let mac = hmac::sign(&mac_key(file_key), header.as_bytes());
    header.push(' ');
    header.push_str(&BASE64.encode(mac));
    header.push('\n');
    header.into_bytes()
}

pub(crate) fn decode<const N: usize>(text: &str) -> Result<[u8; N], Error> {
    BASE64
        .decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(Error::Header)
}

fn check_version(line: &str) -> Result<(), Error> {
    match line.strip_prefix(ORIGIN) {
        Some(VERSION) => Ok(()),
        Some(version) if is_visible(version) => Err(Error::Version),
        _ => Err(Error::Header),
    }
}

fn is_visible(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_graphic())
}

fn mac_key(file_key: &FileKey) -> hmac::Key {
    hmac::Key::new(
        hmac::HMAC_SHA256,
        &derive(&file_key[..], &[], b"header")[..],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "age-encryption.org/v1\n";

    fn read(text: &[u8]) -> Result<Option<usize>, Error> {
        let mut rest = text;
        let header = Reader::default().take(&mut rest)?;
        Ok(header.map(|header| header.stanzas.len()))
    }

    fn with_stanzas(count: usize) -> String {
        let mac = BASE64.encode([0; KEY_LEN]);
        format!("{START}{}--- {mac}\n", "-> odd\n\n".repeat(count))
    }

    #[test]
    fn a_header_has_from_one_to_64_stanzas() {
        assert_eq!(read(with_stanzas(0).as_bytes()), Err(Error::Header));
        assert_eq!(read(with_stanzas(1).as_bytes()), Ok(Some(1)));
        assert_eq!(read(with_stanzas(64).as_bytes()), Ok(Some(64)));
        assert_eq!(read(with_stanzas(65).as_bytes()), Err(Error::Header));
    }

    #[test]
    fn a_header_ends_within_64_kib() {
        let around = with_stanzas(1).len() - "odd".len();
        for (len, expected) in [(MAX_LEN, Ok(Some(1))), (MAX_LEN + 1, Err(Error::Header))] {
            let text = with_stanzas(1).replace("odd", &"o".repeat(len - around));
            assert_eq!(text.len(), len);
            assert_eq!(read(text.as_bytes()), expected);
        }
        assert_eq!(
            read(&[START.as_bytes(), &[b'a'; MAX_LEN]].concat()),
            Err(Error::Header)
        );
    }

    #[test]
    fn a_foreign_file_and_a_later_version_are_told_from_damage() {
        assert_eq!(
            read(b"-----BEGIN AGE ENCRYPTED FILE-----"),
            Err(Error::NotAge)
        );
        assert_eq!(read(b"\x28\xb5\x2f\xfd"), Err(Error::NotAge));
        assert_eq!(read(b"age-encryption.org/v2\n\x00"), Err(Error::Version));
        assert_eq!(read(b"age-encryption.org/v1\r\n"), Err(Error::Header));
        assert_eq!(read(b"age-encryption.org/\n"), Err(Error::Header));
        assert_eq!(read(b"age-encr"), Ok(None));
    }
}
