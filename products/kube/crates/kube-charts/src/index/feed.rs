use std::cell::Cell;
use std::io::{self, Chain, Cursor, Read};

use flate2::read::MultiGzDecoder;

use super::{Error, HELD_LIMIT, INPUT_LIMIT, VALUE_LIMIT};

const GZIP: [u8; 2] = [0x1f, 0x8b];
const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];
pub(super) const BLOCK: usize = 64 * 1024;

pub(super) struct Capped<R> {
    input: R,
    left: u64,
    over: bool,
}

impl<R> Capped<R> {
    pub(super) fn new(input: R, limit: u64) -> Self {
        Self {
            input,
            left: limit,
            over: false,
        }
    }
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if into.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            self.over = self.over || self.input.read(&mut [0])? > 0;
            return if self.over {
                Err(io::Error::other(Error::TooLarge))
            } else {
                Ok(0)
            };
        }
        let room = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .min(into.len());
        let got = self.input.read(&mut into[..room])?;
        self.left = self.left.saturating_sub(got as u64);
        Ok(got)
    }
}

type Whole<R> = Chain<Cursor<Vec<u8>>, Capped<R>>;

enum Form<R> {
    Plain(Whole<R>),
    Packed(Box<MultiGzDecoder<Whole<R>>>),
}

impl<R: Read> Read for Form<R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(input) => input.read(into),
            Self::Packed(input) => input.read(into).map_err(damaged),
        }
    }
}

fn damaged(error: io::Error) -> io::Error {
    let ours = error.get_ref().is_some_and(|cause| cause.is::<Error>());
    match error.kind() {
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            if !ours =>
        {
            io::Error::other(Error::Damaged)
        }
        _ => error,
    }
}

pub struct Unpacked<R>(Capped<Form<R>>);

impl<R: Read> Read for Unpacked<R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.0.read(into)
    }
}

pub fn unpack<R: Read>(input: R) -> Result<Unpacked<R>, Error> {
    unpack_within(input, INPUT_LIMIT)
}

pub(super) fn unpack_within<R: Read>(input: R, limit: u64) -> Result<Unpacked<R>, Error> {
    let mut input = Capped::new(input, limit);
    let mut head = Vec::with_capacity(GZIP.len());
    input
        .by_ref()
        .take(GZIP.len() as u64)
        .read_to_end(&mut head)?;
    let packed = head == GZIP;
    let whole = Cursor::new(head).chain(input);
    let form = if packed {
        Form::Packed(Box::new(MultiGzDecoder::new(whole)))
    } else {
        Form::Plain(whole)
    };
    Ok(Unpacked(Capped::new(form, limit)))
}

pub(super) struct Head {
    pub bytes: Vec<u8>,
    pub is_json: bool,
}

impl Head {
    pub(super) fn of(input: &mut impl Read) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        let mut next = [0];
        while bytes.len() < BLOCK {
            match input.read(&mut next) {
                Ok(0) => break,
                Ok(_) => bytes.push(next[0]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
            if BOM.starts_with(&bytes) || next[0].is_ascii_whitespace() {
                continue;
            }
            let is_json = next == *b"{";
            if is_json && bytes.starts_with(&BOM) {
                bytes.drain(..BOM.len());
            }
            return Ok(Self { bytes, is_json });
        }
        Ok(Self {
            bytes,
            is_json: false,
        })
    }
}

#[derive(Default)]
pub(super) struct Gauge {
    waited: Cell<usize>,
    signs: Cell<usize>,
    line: Cell<usize>,
    fault: Cell<Option<Error>>,
}

impl Gauge {
    pub(super) fn event(&self, line: usize) {
        self.waited.set(0);
        self.signs.set(0);
        self.line.set(line);
    }

    pub(super) fn fail(&self, fault: Error) {
        self.fault.set(Some(fault));
    }

    pub(super) fn fault(&self) -> Option<Error> {
        self.fault.get()
    }
}

pub(super) struct Characters<'g, R> {
    input: R,
    gauge: &'g Gauge,
    block: Vec<u8>,
    kept: usize,
    text: String,
    at: usize,
    ended: bool,
}

impl<'g, R: Read> Characters<'g, R> {
    pub(super) fn new(input: R, gauge: &'g Gauge) -> Self {
        Self {
            input,
            gauge,
            block: vec![0; BLOCK],
            kept: 0,
            text: String::with_capacity(BLOCK),
            at: 0,
            ended: false,
        }
    }

    fn end(&mut self, fault: Option<Error>) {
        self.ended = true;
        self.text.clear();
        self.at = 0;
        self.gauge.fault.set(fault);
    }

    fn refill(&mut self) -> Result<bool, Error> {
        self.text.clear();
        self.at = 0;
        while self.text.is_empty() {
            let got = match self.input.read(&mut self.block[self.kept..]) {
                Ok(got) => got,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            if got == 0 {
                return if self.kept == 0 {
                    Ok(false)
                } else {
                    Err(Error::NotText)
                };
            }
            let filled = self.kept + got;
            let whole = match std::str::from_utf8(&self.block[..filled]) {
                Ok(_) => filled,
                Err(error) if error.error_len().is_none() => error.valid_up_to(),
                Err(_) => return Err(Error::NotText),
            };
            let text = std::str::from_utf8(&self.block[..whole]).map_err(|_| Error::NotText)?;
            self.text.push_str(text);
            self.block.copy_within(whole..filled, 0);
            self.kept = filled - whole;
        }
        Ok(true)
    }
}

fn may_split(sign: char) -> bool {
    matches!(
        sign,
        '[' | ']' | '{' | '}' | ',' | ':' | '?' | '&' | '*' | '!' | '"' | '\''
    )
}

impl<R: Read> Iterator for Characters<'_, R> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        if self.at == self.text.len() {
            if self.ended {
                return None;
            }
            match self.refill() {
                Ok(true) => {}
                Ok(false) => {
                    self.end(None);
                    return None;
                }
                Err(fault) => {
                    self.end(Some(fault));
                    return None;
                }
            }
        }
        let waited = self.gauge.waited.get();
        let signs = self.gauge.signs.get();
        if waited == HELD_LIMIT || signs == VALUE_LIMIT {
            let line = self.gauge.line.get();
            self.end(Some(Error::TooLong { line }));
            return None;
        }
        let sign = self.text[self.at..].chars().next()?;
        self.at += sign.len_utf8();
        self.gauge.waited.set(waited + 1);
        self.gauge.signs.set(signs + usize::from(may_split(sign)));
        Some(sign)
    }
}
