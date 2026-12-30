use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

const MAGIC: [u8; 4] = *b"QFI\xfb";
const WITHOUT_FEATURES: usize = 72;
const WHOLE: usize = 104;
const VERSION: usize = 4;
const PARENT: usize = 8;
const SIZE: usize = 24;
const ENCRYPTION: usize = 32;
const FEATURES: usize = 72;
const UNDERSTOOD: u64 = 1 | 1 << 1 | 1 << 3 | 1 << 4;

pub(crate) fn size(disk: &File) -> io::Result<u64> {
    let mut head = [0; WHOLE];
    let mut read = 0;
    while read < WHOLE {
        match disk.read_at(&mut head[read..], read as u64)? {
            0 => break,
            more => read += more,
        }
    }
    let version = u32::from_be_bytes(at(&head, VERSION));
    let expected = match version {
        2 => WITHOUT_FEATURES,
        3 => WHOLE,
        _ => return Err(unfit("it is not a qcow2 disk of the version 2 or 3")),
    };
    if head[..4] != MAGIC || read < expected {
        return Err(unfit("it is not a qcow2 disk"));
    }
    let features = match version {
        2 => 0,
        _ => u64::from_be_bytes(at(&head, FEATURES)),
    };
    let alone = u64::from_be_bytes(at(&head, PARENT)) == 0
        && u32::from_be_bytes(at(&head, ENCRYPTION)) == 0
        && features & !UNDERSTOOD == 0;
    if !alone {
        return Err(unfit(
            "it has a parent, a file of data beside it, encryption or features the node does not know",
        ));
    }
    Ok(u64::from_be_bytes(at(&head, SIZE)))
}

fn at<const N: usize>(head: &[u8; WHOLE], from: usize) -> [u8; N] {
    std::array::from_fn(|byte| head[from + byte])
}

fn unfit(why: &str) -> io::Error {
    io::Error::other(format!("the disk is not one the node takes: {why}"))
}

#[cfg(feature = "testing")]
pub(crate) fn blank(bytes: u64) -> Vec<u8> {
    let mut head = vec![0; WHOLE];
    head[..4].copy_from_slice(&MAGIC);
    head[VERSION..VERSION + 4].copy_from_slice(&3_u32.to_be_bytes());
    head[20..24].copy_from_slice(&16_u32.to_be_bytes());
    head[SIZE..SIZE + 8].copy_from_slice(&bytes.to_be_bytes());
    head[100..].copy_from_slice(&(WHOLE as u32).to_be_bytes());
    head
}

#[cfg(feature = "testing")]
pub(crate) fn resize(disk: &File, bytes: u64) -> io::Result<()> {
    disk.write_all_at(&bytes.to_be_bytes(), SIZE as u64)
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::io::Write;

    use super::*;

    fn read(head: &[u8]) -> io::Result<u64> {
        let mut disk = tempfile::tempfile().unwrap();
        disk.write_all(head).unwrap();
        size(&disk)
    }

    #[test]
    fn a_disk_that_stands_alone_tells_its_size_and_one_that_leans_on_another_file_is_refused() {
        const BYTES: u64 = 20480 << 20;
        let whole = blank(BYTES);
        assert_eq!(read(&whole).unwrap(), BYTES);
        let changed = |at: usize, byte: u8| {
            let mut head = whole.clone();
            head[at] = byte;
            read(&head)
        };
        assert_eq!(
            read(&[&whole[..7], &[2], &whole[8..72]].concat()).unwrap(),
            BYTES
        );
        assert_eq!(changed(79, 0b1_1011).unwrap(), BYTES);
        for (at, byte) in [
            (0, 0),
            (7, 4),
            (15, 1),
            (35, 1),
            (79, 0b100),
            (79, 0b10_0000),
            (72, 1),
        ] {
            assert!(changed(at, byte).is_err(), "{at}");
        }
        for short in [0, 4, 71, 103] {
            assert!(read(&whole[..short]).is_err(), "{short}");
        }
    }
}
