#![allow(dead_code)]

use std::fmt;
use std::mem;

use keel::sdk::bytes::Bytes;

const OUTPUT: u8 = 0;
const ENDED: u8 = 1;
const OUTPUT_HEAD: usize = 3;
const ENDED_FRAME: usize = 6;
const EXITED: u8 = 1;
const STOPPED: u8 = 2;
const LOST: u8 = 3;
const MISUSED: u8 = 4;

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Said {
    Output(Bytes),
    Ended(Ended),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Exited(i32),
    Stopped,
    Lost,
    Misused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BadFrame;

#[derive(Default)]
pub(crate) struct SaidDecoder(Vec<u8>);

impl fmt::Debug for Said {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Output(output) => write!(formatter, "Output({} bytes)", output.len()),
            Self::Ended(ended) => write!(formatter, "Ended({ended:?})"),
        }
    }
}

impl fmt::Debug for SaidDecoder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SaidDecoder({} bytes)", self.0.len())
    }
}

impl Said {
    pub(crate) fn head(output: &[u8]) -> [u8; OUTPUT_HEAD] {
        debug_assert!((1..=usize::from(u16::MAX)).contains(&output.len()));
        let [.., high, low] = output.len().to_be_bytes();
        [OUTPUT, high, low]
    }
}

impl Ended {
    pub(crate) fn frame(self) -> [u8; ENDED_FRAME] {
        let (reason, code) = match self {
            Self::Exited(code) => (EXITED, code),
            Self::Stopped => (STOPPED, 0),
            Self::Lost => (LOST, 0),
            Self::Misused => (MISUSED, 0),
        };
        let [first, second, third, fourth] = code.to_be_bytes();
        [ENDED, reason, first, second, third, fourth]
    }

    fn read(reason: u8, code: i32) -> Result<Self, BadFrame> {
        match (reason, code) {
            (EXITED, code) => Ok(Self::Exited(code)),
            (STOPPED, 0) => Ok(Self::Stopped),
            (LOST, 0) => Ok(Self::Lost),
            (MISUSED, 0) => Ok(Self::Misused),
            _ => Err(BadFrame),
        }
    }
}

impl SaidDecoder {
    pub(crate) fn decode(&mut self, piece: &mut Bytes) -> Result<Option<Said>, BadFrame> {
        loop {
            let missing = self.length()? - self.0.len();
            if missing == 0 {
                return self.said().map(Some);
            }
            if piece.is_empty() {
                return Ok(None);
            }
            let taken = piece.split_to(missing.min(piece.len()));
            self.0.reserve_exact(missing);
            self.0.extend_from_slice(&taken);
        }
    }

    fn length(&self) -> Result<usize, BadFrame> {
        match self.0[..] {
            [] => Ok(1),
            [OUTPUT, 0, 0, ..] => Err(BadFrame),
            [OUTPUT, high, low, ..] => {
                Ok(OUTPUT_HEAD + usize::from(u16::from_be_bytes([high, low])))
            }
            [OUTPUT, ..] => Ok(OUTPUT_HEAD),
            [ENDED, ..] => Ok(ENDED_FRAME),
            _ => Err(BadFrame),
        }
    }

    fn said(&mut self) -> Result<Said, BadFrame> {
        if let [ENDED, reason, first, second, third, fourth] = self.0[..] {
            let ended = Ended::read(reason, i32::from_be_bytes([first, second, third, fourth]))?;
            self.0.clear();
            return Ok(Said::Ended(ended));
        }
        let frame = Bytes::from(mem::take(&mut self.0));
        Ok(Said::Output(frame.slice(OUTPUT_HEAD..)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO: &[u8] = &[0, 0, 5, b'h', b'e', b'l', b'l', b'o'];

    fn read(pieces: &[&[u8]]) -> Result<Vec<Said>, BadFrame> {
        let mut decoder = SaidDecoder::default();
        let mut said = Vec::new();
        for piece in pieces {
            let mut piece = Bytes::copy_from_slice(piece);
            while let Some(one) = decoder.decode(&mut piece)? {
                said.push(one);
            }
            assert!(piece.is_empty());
        }
        Ok(said)
    }

    fn output(bytes: &[u8]) -> Said {
        Said::Output(Bytes::copy_from_slice(bytes))
    }

    #[test]
    fn a_frame_is_the_same_wherever_it_is_cut() {
        let exited = Ended::Exited(-7);
        let ended: &[u8] = &exited.frame();
        for (bytes, said) in [(HELLO, output(b"hello")), (ended, Said::Ended(exited))] {
            let single: Vec<&[u8]> = bytes.chunks(1).collect();
            assert_eq!(read(&single), Ok(vec![said.clone()]));
            for cut in 0..=bytes.len() {
                let (before, after) = bytes.split_at(cut);
                assert_eq!(read(&[before, after]), Ok(vec![said.clone()]), "{cut}");
            }
            assert_eq!(read(&[&bytes[..bytes.len() - 1]]), Ok(Vec::new()));
        }
    }

    #[test]
    fn one_piece_holds_many_frames_and_the_longest_one() {
        let long = vec![b'x'; usize::from(u16::MAX)];
        for ended in [
            Ended::Exited(137),
            Ended::Stopped,
            Ended::Lost,
            Ended::Misused,
        ] {
            let bytes = [HELLO, &Said::head(&long), &long, &ended.frame()].concat();
            let said = vec![output(b"hello"), output(&long), Said::Ended(ended)];
            assert_eq!(read(&[&bytes]), Ok(said));
        }
    }

    #[test]
    fn a_frame_of_no_known_kind_reason_or_length_ends_the_reading_for_good() {
        for bad in [
            &[2][..],
            &[0, 0, 0],
            &[1, 0, 0, 0, 0, 0],
            &[1, 5, 0, 0, 0, 0],
            &[1, 2, 0, 0, 0, 1],
        ] {
            assert_eq!(read(&[HELLO, bad]), Err(BadFrame), "{bad:?}");
            let mut decoder = SaidDecoder::default();
            for piece in [bad, HELLO] {
                let mut piece = Bytes::copy_from_slice(piece);
                assert_eq!(decoder.decode(&mut piece), Err(BadFrame), "{bad:?}");
            }
        }
    }

    #[test]
    fn nothing_a_container_said_gets_into_a_debug_line() {
        let mut decoder = SaidDecoder::default();
        let mut cut = Bytes::from_static(&HELLO[..7]);
        assert_eq!(decoder.decode(&mut cut), Ok(None));
        assert_eq!(format!("{decoder:?}"), "SaidDecoder(7 bytes)");
        assert_eq!(format!("{:?}", output(b"hello")), "Output(5 bytes)");
    }
}
