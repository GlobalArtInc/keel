use std::cell::Cell;
use std::io::{self, Read};
use std::rc::Rc;

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tar::{EntryType, Header};

use crate::archive::MANIFEST;

pub(crate) fn header(name: &[u8], kind: EntryType, size: u64) -> [u8; 512] {
    let mut header = Header::new_ustar();
    header.as_old_mut().name[..name.len()].copy_from_slice(name);
    header.set_entry_type(kind);
    header.set_mode(0o644);
    header.set_size(size);
    header.set_cksum();
    *header.as_bytes()
}

fn padded(bytes: &mut Vec<u8>) {
    let rest = (512 - bytes.len() % 512) % 512;
    bytes.extend(std::iter::repeat_n(0, rest));
}

pub(crate) fn pax_header(records: &[(&str, &[u8])]) -> Vec<u8> {
    let mut data = Vec::new();
    for (key, value) in records {
        let body = key.len() + value.len() + 3;
        let mut length = body + body.to_string().len();
        if length.to_string().len() != body.to_string().len() {
            length += 1;
        }
        data.extend_from_slice(format!("{length} {key}=").as_bytes());
        data.extend_from_slice(value);
        data.push(b'\n');
    }
    let mut bytes = header(b"././@PaxHeader", EntryType::XHeader, data.len() as u64).to_vec();
    bytes.extend_from_slice(&data);
    padded(&mut bytes);
    bytes
}

pub(crate) fn long_header(kind: EntryType, data: &[u8]) -> Vec<u8> {
    let mut bytes = header(b"././@LongLink", kind, data.len() as u64).to_vec();
    bytes.extend_from_slice(data);
    padded(&mut bytes);
    bytes
}

pub(crate) fn table_json(columns: &[&str], rows: Value) -> Vec<u8> {
    json!({"columns": columns, "rows": rows})
        .to_string()
        .into_bytes()
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn manifest(members: Vec<Value>) -> Value {
    json!({
        "format": "keel-import-mgr5",
        "version": 1,
        "reader": "1.0.0",
        "createdAt": "2026-12-23T10:00:00Z",
        "source": {"id": "0123456789abcdef", "flavour": "hosting", "os": "test"},
        "parts": ["dns"],
        "schema": {"users": ["id", "name"]},
        "members": members,
        "skipped": [],
    })
}

#[derive(Default)]
pub(crate) struct Tar {
    bytes: Vec<u8>,
    listing: Vec<Value>,
}

impl Tar {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn raw(mut self, name: &[u8], kind: EntryType, data: &[u8], listed: bool) -> Self {
        self.bytes
            .extend_from_slice(&header(name, kind, data.len() as u64));
        self.bytes.extend_from_slice(data);
        padded(&mut self.bytes);
        if listed {
            self.list(std::str::from_utf8(name).unwrap(), data);
        }
        self
    }

    pub(crate) fn link(mut self, name: &[u8], target: &[u8], listed: bool) -> Self {
        let mut block = Header::new_old();
        block
            .as_mut_bytes()
            .copy_from_slice(&header(name, EntryType::Symlink, 0));
        block.as_old_mut().linkname[..target.len()].copy_from_slice(target);
        block.set_cksum();
        self.bytes.extend_from_slice(block.as_bytes());
        if listed {
            self.list(std::str::from_utf8(name).unwrap(), b"");
        }
        self
    }

    pub(crate) fn file(self, name: &str, data: &[u8]) -> Self {
        self.raw(name.as_bytes(), EntryType::Regular, data, true)
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    pub(crate) fn list(&mut self, name: &str, data: &[u8]) {
        self.listing.push(json!({
            "name": name,
            "size": data.len(),
            "sha256": sha256_hex(data),
        }));
    }

    pub(crate) fn listing_mut(&mut self) -> &mut Vec<Value> {
        &mut self.listing
    }

    pub(crate) fn bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub(crate) fn bytes_with_manifest(self) -> Vec<u8> {
        let manifest = manifest(self.listing).to_string();
        Self {
            bytes: self.bytes,
            listing: Vec::new(),
        }
        .raw(
            MANIFEST.as_bytes(),
            EntryType::Regular,
            manifest.as_bytes(),
            false,
        )
        .bytes
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        let mut bytes = self.bytes_with_manifest();
        bytes.extend_from_slice(&[0; 10240 - 1024]);
        bytes.extend_from_slice(&[0; 1024]);
        bytes
    }
}

pub(crate) struct Counting<R> {
    inner: R,
    count: Rc<Cell<u64>>,
}

impl Counting<io::Cursor<Vec<u8>>> {
    pub(crate) fn new(bytes: Vec<u8>) -> (Self, Rc<Cell<u64>>) {
        let count = Rc::new(Cell::new(0));
        (
            Self {
                inner: io::Cursor::new(bytes),
                count: Rc::clone(&count),
            },
            count,
        )
    }
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.count.set(self.count.get() + read as u64);
        Ok(read)
    }
}
