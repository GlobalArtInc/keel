use std::io::{self, ErrorKind, Read, Write};

use keel_age::{
    CHUNK_SIZE, Error, Identity, OpenReader, Opener, Recipient, SealWriter, Sealer,
    description_key, open_with_passphrase, seal_with_passphrase, sealed_size,
};
use proptest::prelude::*;
use proptest::test_runner::Config;

const LENGTHS: [usize; 8] = [
    0,
    1,
    CHUNK_SIZE - 1,
    CHUNK_SIZE,
    CHUNK_SIZE + 1,
    2 * CHUNK_SIZE,
    2 * CHUNK_SIZE + 10,
    3 * CHUNK_SIZE,
];
const HEAD: usize = 184;
const SEALED_CHUNK: usize = CHUNK_SIZE + 16;
const IDENTITY: &str = "AGE-SECRET-KEY-1GFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPQ4EGAEX";

fn config(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    }
}

fn identity() -> Identity {
    IDENTITY.parse().unwrap()
}

fn sample(len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| (at % 251) as u8 ^ (at / 251) as u8)
        .collect()
}

fn portions<'a>(bytes: &'a [u8], sizes: &[usize]) -> Vec<&'a [u8]> {
    let mut rest = bytes;
    let mut portions = Vec::new();
    for size in sizes.iter().cycle() {
        if rest.is_empty() {
            break;
        }
        let (portion, after) = rest.split_at(rest.len().min(*size));
        portions.push(portion);
        rest = after;
    }
    portions
}

fn seal(recipient: &Recipient, text: &[u8], sizes: &[usize]) -> Vec<u8> {
    let (mut sealed, mut sealer) = Sealer::to(recipient).unwrap();
    for portion in portions(text, sizes) {
        sealer.update(portion, &mut sealed).unwrap();
    }
    sealer.finish(&mut sealed).unwrap();
    sealed
}

fn open(sealed: &[u8], sizes: &[usize]) -> (Vec<u8>, Result<(), Error>) {
    let mut opener = Opener::with(&identity());
    let mut text = Vec::new();
    let result = portions(sealed, sizes)
        .into_iter()
        .try_for_each(|portion| opener.update(portion, &mut text))
        .and_then(|()| opener.finish(&mut text));
    (text, result)
}

#[test]
fn a_copy_of_every_length_opens_to_the_same_bytes() {
    for len in LENGTHS {
        let text = sample(len);
        for size in [1000, CHUNK_SIZE, SEALED_CHUNK, usize::MAX] {
            let sealed = seal(&identity().recipient(), &text, &[size]);
            assert_eq!(sealed.len() as u64, sealed_size(len as u64));
            let (opened, result) = open(&sealed, &[size]);
            assert_eq!(result, Ok(()));
            assert!(opened == text, "{len} bytes in portions of {size}");
        }
    }
}

#[test]
fn two_copies_of_the_same_bytes_have_nothing_in_common() {
    let recipient = identity().recipient();
    let (first, second) = (
        seal(&recipient, &sample(100), &[100]),
        seal(&recipient, &sample(100), &[100]),
    );
    assert_ne!(first[HEAD - 16..HEAD], second[HEAD - 16..HEAD]);
    assert_ne!(first[HEAD..], second[HEAD..]);
}

#[test]
fn every_byte_of_a_small_copy_counts() {
    let sealed = seal(&identity().recipient(), b"copy", &[4]);
    for at in 0..sealed.len() {
        let mut changed = sealed.clone();
        changed[at] ^= 1 << (at % 8);
        for damaged in [&changed[..], &sealed[..at]] {
            let (text, result) = open(damaged, &[usize::MAX]);
            assert!(result.is_err(), "byte {at}");
            assert!(text.is_empty(), "byte {at}");
        }
    }
}

#[test]
fn a_copy_cut_between_chunks_is_truncated_and_one_with_more_after_it_has_trailing_bytes() {
    let sealed = seal(
        &identity().recipient(),
        &sample(2 * CHUNK_SIZE),
        &[usize::MAX],
    );
    let (text, result) = open(&sealed[..HEAD + SEALED_CHUNK], &[usize::MAX]);
    assert_eq!((text.len(), result), (CHUNK_SIZE, Err(Error::Truncated)));

    let (text, result) = open(&[&sealed[..], b"\n"].concat(), &[usize::MAX]);
    assert_eq!((text.len(), result), (2 * CHUNK_SIZE, Err(Error::Trailing)));
}

#[test]
fn an_opener_that_failed_gives_nothing_more() {
    let mut sealed = seal(
        &identity().recipient(),
        &sample(2 * CHUNK_SIZE),
        &[usize::MAX],
    );
    sealed[HEAD] ^= 1;
    let mut opener = Opener::with(&identity());
    let mut text = Vec::new();
    let (bad, good) = sealed.split_at(HEAD + SEALED_CHUNK + 1);
    assert_eq!(opener.update(bad, &mut text), Err(Error::Chunk));
    assert_eq!(opener.update(&[], &mut text), Err(Error::Chunk));
    assert_eq!(opener.update(good, &mut text), Err(Error::Chunk));
    assert_eq!(opener.finish(&mut text), Err(Error::Chunk));
    assert!(text.is_empty());
}

#[test]
fn another_key_opens_nothing() {
    let sealed = seal(
        &Identity::generate().unwrap().recipient(),
        &sample(100),
        &[100],
    );
    assert_eq!(open(&sealed, &[100]), (Vec::new(), Err(Error::NoMatch)));
}

proptest! {
    #![proptest_config(config(64))]

    #[test]
    fn portions_do_not_matter(
        len in 0..200_000usize,
        sealing in prop::collection::vec(1..100_000usize, 1..6),
        opening in prop::collection::vec(1..100_000usize, 1..6),
    ) {
        let text = sample(len);
        let sealed = seal(&identity().recipient(), &text, &sealing);
        prop_assert_eq!(sealed.len() as u64, sealed_size(len as u64));
        let (opened, result) = open(&sealed, &opening);
        prop_assert_eq!(result, Ok(()));
        prop_assert!(opened == text);
    }

    #[test]
    fn a_damaged_copy_gives_whole_chunks_of_the_text_and_an_error(
        at in any::<prop::sample::Index>(),
        bit in 0..8u32,
        cut in any::<bool>(),
        opening in prop::collection::vec(1..100_000usize, 1..6),
    ) {
        let text = sample(2 * CHUNK_SIZE + 10);
        let mut sealed = seal(&identity().recipient(), &text, &[usize::MAX]);
        let at = at.index(sealed.len());
        if cut {
            sealed.truncate(at);
        } else {
            sealed[at] ^= 1 << bit;
        }
        let (opened, result) = open(&sealed, &opening);
        prop_assert!(result.is_err());
        prop_assert!(text.starts_with(&opened));
        prop_assert_eq!(opened.len() % CHUNK_SIZE, 0);
        prop_assert!(opened.len() <= at);
    }
}

struct Slow {
    bytes: Vec<u8>,
    calls: usize,
}

impl Slow {
    fn turn(&mut self) -> io::Result<()> {
        self.calls += 1;
        match self.calls % 3 {
            0 if self.calls < 20 => Err(ErrorKind::Interrupted.into()),
            1 if self.calls < 20 => Err(ErrorKind::WouldBlock.into()),
            _ => Ok(()),
        }
    }
}

impl Write for Slow {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.turn()?;
        let taken = bytes.len().min(7001);
        self.bytes.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Slow {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.turn()?;
        let taken = self.bytes.len().min(buffer.len()).min(7001);
        buffer[..taken].copy_from_slice(&self.bytes[..taken]);
        self.bytes.drain(..taken);
        Ok(taken)
    }
}

fn patiently<T>(mut attempt: impl FnMut() -> io::Result<T>) -> T {
    loop {
        match attempt() {
            Ok(value) => return value,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn the_pipes_lose_nothing_when_a_call_has_to_be_repeated() {
    let text = sample(3 * CHUNK_SIZE + 5);
    let sink = Slow {
        bytes: Vec::new(),
        calls: 0,
    };
    let mut writer = SealWriter::to(&identity().recipient(), sink).unwrap();
    let mut rest = &text[..];
    while !rest.is_empty() {
        let written = patiently(|| writer.write(rest));
        rest = &rest[written..];
    }
    let mut source = writer.finish().unwrap();
    assert_eq!(source.bytes.len() as u64, sealed_size(text.len() as u64));

    source.calls = 0;
    let mut reader = OpenReader::with(&identity(), source);
    let mut opened = Vec::new();
    let mut buffer = [0; 5000];
    loop {
        let read = patiently(|| reader.read(&mut buffer));
        if read == 0 {
            break;
        }
        opened.extend_from_slice(&buffer[..read]);
    }
    assert!(opened == text);
}

#[test]
fn a_copy_whose_writer_never_finished_is_not_a_whole_one() {
    for len in [2 * CHUNK_SIZE, 2 * CHUNK_SIZE + 10] {
        let text = sample(len);
        let mut sealed: Vec<u8> = Vec::new();
        let mut writer = SealWriter::to(&identity().recipient(), &mut sealed).unwrap();
        writer.write_all(&text).unwrap();
        writer.flush().unwrap();
        drop(writer);
        let (opened, result) = open(&sealed, &[usize::MAX]);
        assert_eq!(result, Err(Error::Truncated));
        assert!(opened.len() <= text.len());
        assert!(text.starts_with(&opened));
    }
}

#[test]
fn a_reader_of_a_cut_copy_never_reports_the_end() {
    let sealed = seal(
        &identity().recipient(),
        &sample(CHUNK_SIZE + 10),
        &[usize::MAX],
    );
    let mut reader = OpenReader::with(&identity(), &sealed[..sealed.len() - 1]);
    let mut text = Vec::new();
    let error = reader.read_to_end(&mut text).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert_eq!(text.len(), CHUNK_SIZE);
    assert!(reader.read(&mut [0; 10]).is_err());
}

#[test]
fn a_passphrase_opens_what_it_sealed_and_nothing_else_does() {
    let sealed = seal_with_passphrase(IDENTITY.as_bytes(), "a long enough one").unwrap();
    assert!(sealed.starts_with(b"age-encryption.org/v1\n-> scrypt "));
    let line = sealed.split(|byte| *byte == b'\n').nth(1).unwrap();
    assert!(line.ends_with(b" 16"));

    let opened = open_with_passphrase(&sealed, "a long enough one").unwrap();
    assert_eq!(*opened, IDENTITY.as_bytes());
    for (passphrase, error) in [("another", Error::NoMatch), ("", Error::EmptyPassphrase)] {
        assert_eq!(open_with_passphrase(&sealed, passphrase).err(), Some(error));
    }
    assert_eq!(open(&sealed, &[100]), (Vec::new(), Err(Error::NoMatch)));
    let copy = seal(&identity().recipient(), b"copy", &[4]);
    assert_eq!(
        open_with_passphrase(&copy, "a long enough one").err(),
        Some(Error::NoMatch)
    );
    assert_eq!(
        seal_with_passphrase(b"key", "").err(),
        Some(Error::EmptyPassphrase)
    );
}

#[test]
fn a_description_is_signed_with_a_key_of_the_identity() {
    let key = description_key(&identity());
    let signature = key.sign(b"{\"format\":1}");
    let text: String = signature.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(
        text,
        "dc42262b8e704c19317a3e3272a847f600cb48ea6df048ef1f3aa8c0552ef3cc"
    );
    assert_eq!(key.verify(b"{\"format\":1}", &signature), Ok(()));

    let other = description_key(&Identity::generate().unwrap());
    for refused in [
        key.verify(b"{\"format\":2}", &signature),
        key.verify(b"{\"format\":1}", &signature[..31]),
        key.verify(b"{\"format\":1}", &[]),
        other.verify(b"{\"format\":1}", &signature),
    ] {
        assert_eq!(refused, Err(Error::Signature));
    }
}
