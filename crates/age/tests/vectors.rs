use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::ZlibDecoder;
use keel_age::{Error, Identity, OpenReader, Opener, open_with_passphrase};
use ring::digest::{SHA256, digest};

const VECTORS: &str = "tests/cctv/testdata";
const COUNT: usize = 92;
const EXACT: [(&str, Error); 13] = [
    ("empty", Error::Truncated),
    ("scrypt_work_factor_23", Error::TooCostly),
    ("scrypt_work_factor_overflow", Error::TooCostly),
    ("stream_bad_tag", Error::Chunk),
    ("stream_last_chunk_empty", Error::Chunk),
    ("stream_no_chunks", Error::Truncated),
    ("stream_no_final_full", Error::Truncated),
    ("stream_no_nonce", Error::Truncated),
    ("stream_short_nonce", Error::Truncated),
    ("stream_trailing_garbage_long", Error::Trailing),
    ("stream_trailing_garbage_short", Error::Trailing),
    ("stream_two_final_chunks", Error::Trailing),
    ("version_unsupported", Error::Version),
];

struct Vector {
    name: String,
    head: String,
    sealed: Vec<u8>,
}

impl Vector {
    fn read(path: &Path) -> Self {
        let bytes = fs::read(path).unwrap();
        let end = bytes.windows(2).position(|two| two == b"\n\n").unwrap();
        let mut vector = Self {
            name: path.file_name().unwrap().to_str().unwrap().to_owned(),
            head: String::from_utf8(bytes[..end].to_vec()).unwrap(),
            sealed: bytes[end + 2..].to_vec(),
        };
        if let Some(way) = vector.field("compressed") {
            assert_eq!(way, "zlib");
            let mut sealed = Vec::new();
            ZlibDecoder::new(&bytes[end + 2..])
                .read_to_end(&mut sealed)
                .unwrap();
            vector.sealed = sealed;
        }
        vector
    }

    fn fields(&self, name: &'static str) -> impl Iterator<Item = &str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(": "))
            .filter(move |(key, _)| *key == name)
            .map(|(_, value)| value)
    }

    fn field(&self, name: &'static str) -> Option<&str> {
        self.fields(name).next()
    }

    fn check(&self, text: &[u8], result: Result<(), Error>) {
        let name = &self.name;
        let expected = self.field("expect").unwrap();
        let fits = match expected {
            "success" => result == Ok(()),
            "no match" => result == Err(Error::NoMatch),
            "HMAC failure" => result == Err(Error::Header),
            "header failure" => matches!(
                result,
                Err(Error::Header | Error::Version | Error::TooCostly | Error::Truncated)
            ),
            "payload failure" => {
                matches!(
                    result,
                    Err(Error::Chunk | Error::Truncated | Error::Trailing)
                )
            }
            other => panic!("{name} expects {other}"),
        };
        assert!(fits, "{name} expects {expected}, got {result:?}");
        if let Some((_, error)) = EXACT.iter().find(|(exact, _)| exact == name) {
            assert_eq!(result, Err(*error), "{name}");
        }
        match self.field("payload") {
            Some(payload) => assert_eq!(hex(digest(&SHA256, text).as_ref()), payload, "{name}"),
            None => assert!(text.is_empty(), "{name} gave text"),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn in_portions(identity: &Identity, sealed: &[u8], size: usize) -> (Vec<u8>, Result<(), Error>) {
    let mut opener = Opener::with(identity);
    let mut text = Vec::new();
    let result = sealed
        .chunks(size)
        .try_for_each(|portion| opener.update(portion, &mut text))
        .and_then(|()| opener.finish(&mut text));
    (text, result)
}

fn through_the_reader(identity: &Identity, sealed: &[u8]) -> (Vec<u8>, Result<(), Error>) {
    let mut text = Vec::new();
    let result = OpenReader::with(identity, sealed).read_to_end(&mut text);
    let result = result
        .map(|_| ())
        .map_err(|error| *error.get_ref().unwrap().downcast_ref::<Error>().unwrap());
    (text, result)
}

#[test]
fn every_shared_vector_ends_the_way_it_says() {
    let mut paths: Vec<_> = fs::read_dir(VECTORS)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    assert_eq!(paths.len(), COUNT);

    for path in paths {
        let vector = Vector::read(&path);
        let passphrases: Vec<_> = vector.fields("passphrase").collect();
        let mut identities: Vec<Identity> = vector
            .fields("identity")
            .map(|identity| identity.parse().unwrap())
            .collect();
        if identities.is_empty() && passphrases.is_empty() {
            identities.push(Identity::generate().unwrap());
        }
        for identity in identities {
            let smallest = if vector.sealed.len() < 4096 { 1 } else { 4093 };
            for size in [smallest, vector.sealed.len().max(1)] {
                let (text, result) = in_portions(&identity, &vector.sealed, size);
                vector.check(&text, result);
            }
            let (text, result) = through_the_reader(&identity, &vector.sealed);
            vector.check(&text, result);
        }
        for passphrase in passphrases {
            match open_with_passphrase(&vector.sealed, passphrase) {
                Ok(text) => vector.check(&text, Ok(())),
                Err(error) => vector.check(&[], Err(error)),
            }
        }
    }
}
