use std::cell::Cell;
use std::fmt;
use std::io::{self, BufReader, Read};

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use super::feed::{BLOCK, Gauge};
use super::reader::Reader;
use super::{Error, Index, VALUE_LIMIT};

const REFUSED: &str = "refused";

pub(super) fn follow(input: impl Read, gauge: &Gauge) -> Result<Index, Error> {
    let fault = Cell::new(None);
    let mut reader = Reader::default();
    let shortened = BufReader::with_capacity(BLOCK, Shortened::new(input, gauge));
    let mut json = serde_json::Deserializer::from_reader(shortened);
    let node = Node {
        reader: &mut reader,
        fault: &fault,
    };
    node.deserialize(&mut json)
        .and_then(|()| json.end())
        .map_err(|error| {
            fault
                .get()
                .unwrap_or(Error::Syntax { line: 0 })
                .at(error.line())
        })?;
    reader.end()
}

struct Node<'r> {
    reader: &'r mut Reader,
    fault: &'r Cell<Option<Error>>,
}

impl Node<'_> {
    fn scalar<E: de::Error>(self, text: &str, plain: bool) -> Result<(), E> {
        noted(self.fault, self.reader.scalar(text, plain, 0))
    }
}

fn noted<E: de::Error>(fault: &Cell<Option<Error>>, outcome: Result<(), Error>) -> Result<(), E> {
    outcome.map_err(|error| {
        fault.set(Some(error));
        E::custom(REFUSED)
    })
}

impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Node<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        self.scalar("", true)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<(), E> {
        self.scalar(if value { "true" } else { "false" }, true)
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<(), E> {
        self.scalar(&value.to_string(), true)
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<(), E> {
        self.scalar(&value.to_string(), true)
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<(), E> {
        self.scalar(&value.to_string(), true)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<(), E> {
        self.scalar(value, false)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<(), A::Error> {
        let Self { reader, fault } = self;
        noted::<A::Error>(fault, reader.open(false, 0))?;
        while items
            .next_element_seed(Node {
                reader: &mut *reader,
                fault,
            })?
            .is_some()
        {}
        reader.close();
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut members: A) -> Result<(), A::Error> {
        let Self { reader, fault } = self;
        noted::<A::Error>(fault, reader.open(true, 0))?;
        while members
            .next_key_seed(Node {
                reader: &mut *reader,
                fault,
            })?
            .is_some()
        {
            members.next_value_seed(Node {
                reader: &mut *reader,
                fault,
            })?;
        }
        reader.close();
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum At {
    Outside,
    Text,
    Escape,
    Hex { left: u8, high: bool },
}

struct Shortened<'g, R> {
    input: R,
    gauge: &'g Gauge,
    at: At,
    line: usize,
    length: usize,
    cut: bool,
    half: bool,
}

impl<'g, R> Shortened<'g, R> {
    fn new(input: R, gauge: &'g Gauge) -> Self {
        Self {
            input,
            gauge,
            at: At::Outside,
            line: 1,
            length: 0,
            cut: false,
            half: false,
        }
    }

    fn fail(&self, fault: Error) -> io::Error {
        self.gauge.fail(fault);
        io::Error::other(fault)
    }

    fn keeps(&mut self, byte: u8) -> io::Result<bool> {
        self.length += 1;
        match self.at {
            At::Outside => {
                match byte {
                    b'"' => self.at = At::Text,
                    b'\n' => self.line += 1,
                    _ => {}
                }
                if matches!(
                    byte,
                    b'"' | b'[' | b']' | b'{' | b'}' | b',' | b':' | b' ' | b'\t' | b'\r' | b'\n'
                ) {
                    self.length = 0;
                } else if self.length > VALUE_LIMIT {
                    return Err(self.fail(Error::TooLong { line: self.line }));
                }
                return Ok(true);
            }
            At::Text if byte == b'"' => {
                self.at = At::Outside;
                self.length = 0;
                self.cut = false;
                self.half = false;
                return Ok(true);
            }
            At::Text if is_continuation(byte) => {}
            At::Text => {
                self.cut = self.cut || (self.length > VALUE_LIMIT && !self.half);
                self.half = false;
                if byte == b'\\' {
                    self.at = At::Escape;
                }
            }
            At::Escape if byte == b'u' => {
                self.at = At::Hex {
                    left: 4,
                    high: true,
                };
            }
            At::Escape => self.at = At::Text,
            At::Hex { left, high } => {
                let high = high
                    && match left {
                        4 => matches!(byte, b'd' | b'D'),
                        3 => matches!(byte, b'8' | b'9' | b'a' | b'b' | b'A' | b'B'),
                        _ => true,
                    };
                if left == 1 {
                    self.half = high;
                    self.at = At::Text;
                } else {
                    self.at = At::Hex {
                        left: left - 1,
                        high,
                    };
                }
            }
        }
        Ok(!self.cut)
    }
}

fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

impl<R: Read> Read for Shortened<'_, R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            let got = match self.input.read(into) {
                Ok(0) => return Ok(0),
                Ok(got) => got,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                Err(error) => return Err(self.fail(error.into())),
            };
            let (mut at, mut kept) = (0, 0);
            while at < got {
                let byte = into[at];
                at += 1;
                if self.keeps(byte)? {
                    into[kept] = byte;
                    kept += 1;
                }
            }
            if kept > 0 {
                return Ok(kept);
            }
        }
    }
}
