use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

const HEAD: usize = 4096;
const MAGIC: [u8; 4] = *b"QFI\xfb";
const VERSION: usize = 4;
const PARENT: usize = 8;
const PARENT_LENGTH: usize = 16;
const CLUSTER_BITS: usize = 20;
const SIZE: usize = 24;
const ENCRYPTION: usize = 32;
const SNAPSHOTS: usize = 60;
const NEEDED_FEATURES: usize = 72;
const CLEARED_FEATURES: usize = 88;
const LENGTH: usize = 100;
const WHOLE: usize = 104;
const NAMES_OF_FEATURES: u32 = 0x6803_f857;
const EXTENSION: usize = 8;

pub(crate) fn disk_bytes(image: &File) -> io::Result<Result<u64, &'static str>> {
    let mut head = [0; HEAD];
    let mut read = 0;
    while read < HEAD {
        match image.read_at(&mut head[read..], read as u64)? {
            0 => break,
            more => read += more,
        }
    }
    Ok(checked(&head[..read]))
}

fn checked(head: &[u8]) -> Result<u64, &'static str> {
    const SHORT: &str = "its header is cut short";

    if head.get(..MAGIC.len()) != Some(&MAGIC) || number(head, VERSION) != Some(3) {
        return Err("it is not a qcow2 image of the version 3");
    }
    let [parent, needed, cleared, size] =
        [PARENT, NEEDED_FEATURES, CLEARED_FEATURES, SIZE].map(|at| long(head, at));
    let [parent_length, encryption, snapshots, cluster_bits, length] =
        [PARENT_LENGTH, ENCRYPTION, SNAPSHOTS, CLUSTER_BITS, LENGTH].map(|at| number(head, at));
    if parent.ok_or(SHORT)? != 0 || parent_length.ok_or(SHORT)? != 0 {
        return Err("it has a parent");
    }
    if encryption.ok_or(SHORT)? != 0 {
        return Err("it is encrypted");
    }
    if snapshots.ok_or(SHORT)? != 0 {
        return Err("it has snapshots");
    }
    if needed.ok_or(SHORT)? != 0 || cleared.ok_or(SHORT)? != 0 {
        return Err("it has features the node does not take");
    }
    if !(9..=21).contains(&cluster_bits.ok_or(SHORT)?) {
        return Err("its clusters have no size qcow2 knows");
    }
    let length = usize::try_from(length.ok_or(SHORT)?).map_err(|_| SHORT)?;
    if length < WHOLE || !length.is_multiple_of(8) {
        return Err("its header has no length qcow2 knows");
    }
    plain(head, length)?;
    match size.ok_or(SHORT)? {
        0 => Err("it is empty"),
        size => Ok(size),
    }
}

fn plain(head: &[u8], mut at: usize) -> Result<(), &'static str> {
    loop {
        let kind = number(head, at).ok_or("its header is longer than the node reads")?;
        match kind {
            0 => return Ok(()),
            NAMES_OF_FEATURES => {}
            _ => {
                return Err(
                    "its header names a file beside it or something the node does not know",
                );
            }
        }
        at = number(head, at + 4)
            .and_then(|length| usize::try_from(length).ok())
            .and_then(|length| length.checked_next_multiple_of(8))
            .and_then(|length| at.checked_add(EXTENSION)?.checked_add(length))
            .ok_or("its header is longer than the node reads")?;
    }
}

fn number(head: &[u8], at: usize) -> Option<u32> {
    let bytes = head.get(at..)?.first_chunk()?;
    Some(u32::from_be_bytes(*bytes))
}

fn long(head: &[u8], at: usize) -> Option<u64> {
    let bytes = head.get(at..)?.first_chunk()?;
    Some(u64::from_be_bytes(*bytes))
}

#[cfg(feature = "testing")]
pub(crate) fn blank(bytes: u64) -> Vec<u8> {
    let mut head = vec![0; WHOLE + EXTENSION];
    let mut put = |at: usize, value: &[u8]| head[at..at + value.len()].copy_from_slice(value);
    put(0, &MAGIC);
    put(VERSION, &3_u32.to_be_bytes());
    put(CLUSTER_BITS, &16_u32.to_be_bytes());
    put(SIZE, &bytes.to_be_bytes());
    put(LENGTH, &(WHOLE as u32).to_be_bytes());
    head
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    const BYTES: u64 = 2252 << 20;

    #[test]
    fn an_image_that_stands_alone_tells_the_size_of_its_disk() {
        let mut image = tempfile::tempfile().unwrap();
        io::Write::write_all(&mut image, &blank(BYTES)).unwrap();
        assert_eq!(disk_bytes(&image).unwrap(), Ok(BYTES));
        let names = [
            &NAMES_OF_FEATURES.to_be_bytes()[..],
            &[0, 0, 0, 45],
            &[7; 48],
        ]
        .concat();
        let named = [&blank(BYTES)[..WHOLE], &names, &[0; 8]].concat();
        assert_eq!(checked(&named), Ok(BYTES));
    }

    #[test]
    fn a_header_that_leans_on_something_else_or_is_cut_short_is_refused() {
        let whole = blank(BYTES);
        for (at, byte) in [
            (0, 0),
            (VERSION + 3, 2),
            (PARENT + 7, 1),
            (PARENT_LENGTH + 3, 1),
            (CLUSTER_BITS + 3, 8),
            (CLUSTER_BITS + 3, 22),
            (ENCRYPTION + 3, 1),
            (SNAPSHOTS + 3, 1),
            (NEEDED_FEATURES, 1),
            (NEEDED_FEATURES + 7, 1),
            (NEEDED_FEATURES + 7, 1 << 2),
            (CLEARED_FEATURES + 7, 1 << 1),
            (LENGTH + 3, 72),
            (LENGTH, 0xff),
        ] {
            let mut head = whole.clone();
            head[at] = byte;
            assert!(checked(&head).is_err(), "{at} {byte}");
        }
        for extension in [0xe279_2aca_u32, 0x4441_5441, 0x0537_be77, 0x2385_2875, 1] {
            let mut head = whole.clone();
            head[WHOLE..WHOLE + 4].copy_from_slice(&extension.to_be_bytes());
            assert!(checked(&head).is_err(), "{extension:x}");
        }
        for length in [u32::MAX, 4096, i32::MAX as u32] {
            let endless = [NAMES_OF_FEATURES.to_be_bytes(), length.to_be_bytes()].concat();
            let head = [&whole[..WHOLE], &endless, &[0; 8]].concat();
            assert!(checked(&head).is_err(), "{length}");
        }
        for short in 0..WHOLE + 4 {
            assert!(checked(&whole[..short]).is_err(), "{short}");
        }
        assert_eq!(checked(&blank(0)), Err("it is empty"));
    }
}
