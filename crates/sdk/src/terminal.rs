use std::fmt;
use std::mem;
use std::ops::RangeInclusive;

use bytes::Bytes;

mod relay;

pub use relay::{End, TerminalSession, relay};

pub const SIDE_MAX: u16 = 500;

const SIDE: RangeInclusive<u16> = 1..=SIDE_MAX;
const INPUT: u8 = 0;
const RESIZE: u8 = 1;
const INPUT_HEAD: usize = 3;
const RESIZE_FRAME: usize = 5;

#[derive(Clone, PartialEq, Eq)]
pub enum Frame {
    Input(Bytes),
    Resize { columns: u16, rows: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("a frame of a terminal is of an unknown kind")]
    Kind,
    #[error("a window has from 1 to {SIDE_MAX} columns and rows")]
    Size,
}

#[derive(Default)]
pub struct Decoder(Vec<u8>);

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(bytes) => write!(f, "Input({} bytes)", bytes.len()),
            Self::Resize { columns, rows } => write!(f, "Resize({columns}x{rows})"),
        }
    }
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Decoder({} bytes)", self.0.len())
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn decode(&mut self, piece: &mut Bytes) -> Result<Option<Frame>, FrameError> {
        loop {
            let missing = self.length()? - self.0.len();
            if missing == 0 {
                return self.frame().map(Some);
            }
            if piece.is_empty() {
                return Ok(None);
            }
            let taken = piece.split_to(missing.min(piece.len()));
            self.0.reserve_exact(missing);
            self.0.extend_from_slice(&taken);
        }
    }

    fn length(&self) -> Result<usize, FrameError> {
        match self.0[..] {
            [] => Ok(1),
            [INPUT, high, low, ..] => Ok(INPUT_HEAD + usize::from(u16::from_be_bytes([high, low]))),
            [INPUT, ..] => Ok(INPUT_HEAD),
            [RESIZE, ..] => Ok(RESIZE_FRAME),
            _ => Err(FrameError::Kind),
        }
    }

    fn frame(&mut self) -> Result<Frame, FrameError> {
        if let [RESIZE, wide, wide_low, high, high_low] = self.0[..] {
            let columns = u16::from_be_bytes([wide, wide_low]);
            let rows = u16::from_be_bytes([high, high_low]);
            if !SIDE.contains(&columns) || !SIDE.contains(&rows) {
                return Err(FrameError::Size);
            }
            self.0.clear();
            return Ok(Frame::Resize { columns, rows });
        }
        let frame = Bytes::from(mem::take(&mut self.0));
        Ok(Frame::Input(frame.slice(INPUT_HEAD..)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LS: &[u8] = &[0, 0, 3, b'l', b's', b'\n'];
    const WINDOW: &[u8] = &[1, 1, 244, 0, 1];

    fn read(pieces: &[&[u8]]) -> Result<Vec<Frame>, FrameError> {
        let mut decoder = Decoder::new();
        let mut frames = Vec::new();
        for piece in pieces {
            let mut piece = Bytes::copy_from_slice(piece);
            while let Some(frame) = decoder.decode(&mut piece)? {
                frames.push(frame);
            }
            assert!(piece.is_empty());
        }
        Ok(frames)
    }

    fn input(bytes: &[u8]) -> Frame {
        Frame::Input(Bytes::copy_from_slice(bytes))
    }

    fn window(columns: u16, rows: u16) -> Vec<u8> {
        [&[1][..], &columns.to_be_bytes(), &rows.to_be_bytes()].concat()
    }

    #[test]
    fn a_frame_is_the_same_wherever_its_bytes_are_cut() {
        let resize = Frame::Resize {
            columns: 500,
            rows: 1,
        };
        for (bytes, frame) in [(LS, input(b"ls\n")), (WINDOW, resize)] {
            let single: Vec<&[u8]> = bytes.chunks(1).collect();
            assert_eq!(read(&single), Ok(vec![frame.clone()]));
            for cut in 0..=bytes.len() {
                let (before, after) = bytes.split_at(cut);
                assert_eq!(read(&[before, after]), Ok(vec![frame.clone()]), "{cut}");
            }
            assert_eq!(read(&[&bytes[..bytes.len() - 1]]), Ok(Vec::new()));
        }
    }

    #[test]
    fn one_piece_holds_many_frames_and_the_longest_one() {
        let long = vec![b'x'; usize::from(u16::MAX)];
        let bytes = [LS, WINDOW, &[0, 0, 0], &[0, 255, 255], &long, LS].concat();
        let resize = Frame::Resize {
            columns: 500,
            rows: 1,
        };
        let ls = input(b"ls\n");
        assert_eq!(
            read(&[&bytes]),
            Ok(vec![ls.clone(), resize, input(b""), input(&long), ls])
        );
    }

    #[test]
    fn an_unknown_kind_and_a_window_out_of_bounds_end_the_reading_for_good() {
        assert_eq!(read(&[LS, &[2]]), Err(FrameError::Kind));
        for (columns, rows) in [(0, 24), (80, 0), (501, 24), (80, 501)] {
            assert_eq!(read(&[&window(columns, rows)]), Err(FrameError::Size));
        }
        let mut decoder = Decoder::new();
        for piece in [window(0, 0), LS.to_vec()] {
            let mut piece = Bytes::from(piece);
            assert_eq!(decoder.decode(&mut piece), Err(FrameError::Size));
        }
    }

    #[test]
    fn nothing_typed_gets_into_a_debug_line() {
        let mut decoder = Decoder::new();
        let mut cut = Bytes::from_static(&LS[..5]);
        assert_eq!(decoder.decode(&mut cut), Ok(None));
        assert_eq!(format!("{decoder:?}"), "Decoder(5 bytes)");
        assert_eq!(format!("{:?}", input(b"ls\n")), "Input(3 bytes)");
    }
}
