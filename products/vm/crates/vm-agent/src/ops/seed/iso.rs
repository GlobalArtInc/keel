const SECTOR: usize = 2048;
const LABEL: &str = "cidata";
const DESCRIPTORS: usize = 16;
const PRIMARY: Tree = Tree {
    table: 19,
    root: 23,
    wide: false,
};
const JOLIET: Tree = Tree {
    table: 21,
    root: 24,
    wide: true,
};
const DATA: usize = 25;
const NAMES: [(&str, &str); 3] = [
    ("meta-data", "METADATA."),
    ("network-config", "NETWORKC."),
    ("user-data", "USERDATA."),
];
const UCS2_LEVEL_3: &[u8] = b"%/E";
const DATE: [u8; 7] = [100, 1, 1, 0, 0, 0, 0];
const LONG_DATE: &[u8; 17] = b"2000010100000000\0";
const NO_DATE: &[u8; 17] = b"0000000000000000\0";
const DIRECTORY: u8 = 2;

struct Tree {
    table: usize,
    root: usize,
    wide: bool,
}

pub(super) fn image(files: [&[u8]; 3]) -> Vec<u8> {
    let mut at = DATA;
    let extents = files.map(|file| {
        let extent = at;
        at += file.len().div_ceil(SECTOR);
        extent
    });
    let mut image = vec![0; at * SECTOR];
    let mut place = |sector: usize, bytes: &[u8]| {
        let from = sector * SECTOR;
        image[from..from + bytes.len()].copy_from_slice(bytes);
    };
    place(DESCRIPTORS, &descriptor(&PRIMARY, at));
    place(DESCRIPTORS + 1, &descriptor(&JOLIET, at));
    place(DESCRIPTORS + 2, b"\xffCD001\x01");
    for tree in [PRIMARY, JOLIET] {
        let root = number(tree.root);
        place(tree.table, &path_table(root.to_le_bytes(), [1, 0]));
        place(tree.table + 1, &path_table(root.to_be_bytes(), [0, 1]));
        let mut listing = record(tree.root, SECTOR, DIRECTORY, &[0]);
        listing.extend(record(tree.root, SECTOR, DIRECTORY, &[1]));
        for (at, (name, short)) in NAMES.into_iter().enumerate() {
            let name = if tree.wide { name } else { short };
            let name = tree.text(&format!("{name};1"));
            listing.extend(record(extents[at], files[at].len(), 0, &name));
        }
        place(tree.root, &listing);
    }
    for (file, extent) in files.into_iter().zip(extents) {
        place(extent, file);
    }
    image
}

impl Tree {
    fn text(&self, text: &str) -> Vec<u8> {
        if self.wide {
            text.encode_utf16().flat_map(u16::to_be_bytes).collect()
        } else {
            text.as_bytes().to_vec()
        }
    }

    fn field(&self, text: &str, length: usize) -> Vec<u8> {
        let mut field = self.text(text);
        let space = self.text(" ");
        while field.len() + space.len() <= length {
            field.extend(&space);
        }
        field.resize(length, 0);
        field
    }
}

fn descriptor(tree: &Tree, sectors: usize) -> Vec<u8> {
    let mut bytes = vec![if tree.wide { 2 } else { 1 }];
    bytes.extend(b"CD001\x01\0");
    bytes.extend(tree.field("", 32));
    bytes.extend(tree.field(LABEL, 32));
    bytes.extend([0; 8]);
    bytes.extend(both(sectors));
    let mut escapes = [0; 32];
    if tree.wide {
        escapes[..UCS2_LEVEL_3.len()].copy_from_slice(UCS2_LEVEL_3);
    }
    bytes.extend(escapes);
    bytes.extend([1, 0, 0, 1]);
    bytes.extend([1, 0, 0, 1]);
    bytes.extend([0, 8, 8, 0]);
    bytes.extend(both(path_table([0; 4], [0; 2]).len()));
    bytes.extend(number(tree.table).to_le_bytes());
    bytes.extend([0; 4]);
    bytes.extend(number(tree.table + 1).to_be_bytes());
    bytes.extend([0; 4]);
    bytes.extend(record(tree.root, SECTOR, DIRECTORY, &[0]));
    for length in [128, 128, 128, 128, 37, 37, 37] {
        bytes.extend(tree.field("", length));
    }
    for date in [LONG_DATE, LONG_DATE, NO_DATE, NO_DATE] {
        bytes.extend(date);
    }
    bytes.push(1);
    bytes
}

fn path_table(root: [u8; 4], parent: [u8; 2]) -> Vec<u8> {
    let mut table = vec![1, 0];
    table.extend(root);
    table.extend(parent);
    table.extend([0, 0]);
    table
}

fn record(extent: usize, size: usize, flags: u8, name: &[u8]) -> Vec<u8> {
    let mut record = vec![0, 0];
    record.extend(both(extent));
    record.extend(both(size));
    record.extend(DATE);
    record.extend([flags, 0, 0, 1, 0, 0, 1]);
    record.push(byte(name.len()));
    record.extend(name);
    if record.len() % 2 == 1 {
        record.push(0);
    }
    record[0] = byte(record.len());
    record
}

fn both(value: usize) -> [u8; 8] {
    let mut field = [0; 8];
    field[..4].copy_from_slice(&number(value).to_le_bytes());
    field[4..].copy_from_slice(&number(value).to_be_bytes());
    field
}

fn number(value: usize) -> u32 {
    u32::try_from(value).expect("an image of three small files")
}

fn byte(value: usize) -> u8 {
    u8::try_from(value).expect("a short name")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const LABELS: [&[u8]; 2] = [b"cidata    ", b"\0c\0i\0d\0a\0t\0a\0 \0 "];

    fn word(image: &[u8], at: usize) -> usize {
        let field: [u8; 8] = image[at..at + 8].try_into().unwrap();
        let little = u32::from_le_bytes(field[..4].try_into().unwrap());
        let big = u32::from_be_bytes(field[4..].try_into().unwrap());
        assert_eq!(little, big);
        little.try_into().unwrap()
    }

    pub(in super::super) fn opened(image: &[u8], volume: usize) -> Vec<(String, Vec<u8>)> {
        let descriptor = &image[(DESCRIPTORS + volume) * SECTOR..][..SECTOR];
        assert_eq!(
            descriptor[..7],
            [&[volume as u8 + 1], &b"CD001\x01"[..]].concat()
        );
        assert!(descriptor[40..].starts_with(LABELS[volume]));
        assert_eq!(word(descriptor, 80) * SECTOR, image.len());
        let root = word(descriptor, 156 + 2) * SECTOR;
        let mut files = Vec::new();
        let mut at = root;
        while image[at] != 0 {
            let record = &image[at..at + usize::from(image[at])];
            at += record.len();
            let name = &record[33..33 + usize::from(record[32])];
            if record[25] == DIRECTORY {
                assert_eq!(word(record, 2) * SECTOR, root);
                continue;
            }
            let name = match volume {
                0 => String::from_utf8(name.to_vec()).unwrap(),
                _ => {
                    let units = name
                        .chunks(2)
                        .map(|two| u16::from_be_bytes([two[0], two[1]]));
                    char::decode_utf16(units).map(Result::unwrap).collect()
                }
            };
            let from = word(record, 2) * SECTOR;
            files.push((name, image[from..from + word(record, 10)].to_vec()));
        }
        files
    }

    fn files() -> [Vec<u8>; 3] {
        [vec![b'm'; 2048], vec![b'n'; 2049], b"user".to_vec()]
    }

    fn of(files: &[Vec<u8>; 3]) -> Vec<u8> {
        image(files.each_ref().map(Vec::as_slice))
    }

    #[test]
    fn both_volumes_of_an_image_name_the_same_three_files() {
        let image = of(&files());
        assert_eq!(image.len(), (DATA + 1 + 2 + 1) * SECTOR);
        for (volume, names) in [
            (0, ["METADATA.;1", "NETWORKC.;1", "USERDATA.;1"]),
            (1, ["meta-data;1", "network-config;1", "user-data;1"]),
        ] {
            let expected: Vec<_> = names.map(str::to_owned).into_iter().zip(files()).collect();
            assert_eq!(opened(&image, volume), expected);
        }
    }

    #[cfg(all(target_os = "linux", feature = "testing"))]
    #[test]
    #[ignore = "mounts the image, so it needs root on Linux"]
    fn linux_mounts_the_image_and_finds_the_label_and_the_three_files() {
        use std::fs;
        use std::process::Command;

        let run = |program: &str, args: &[&str]| {
            let output = Command::new(program).args(args).output().unwrap();
            assert!(output.status.success(), "{program}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let (image, at) = (dir.path().join("seed.iso"), dir.path().join("at"));
        fs::write(&image, of(&files())).unwrap();
        fs::create_dir(&at).unwrap();
        let (image, at) = (image.to_str().unwrap(), at.to_str().unwrap());
        for (field, expected) in [("LABEL", LABEL), ("TYPE", "iso9660")] {
            let value = run("blkid", &["-p", "-s", field, "-o", "value", image]);
            assert_eq!(value.trim_end(), expected);
        }
        run("mount", &["-t", "iso9660", "-o", "loop,ro", image, at]);
        let found = ["meta-data", "network-config", "user-data"]
            .map(|name| fs::read(format!("{at}/{name}")));
        let names = fs::read_dir(at).unwrap().count();
        run("umount", &[at]);
        assert_eq!(found.map(Result::unwrap), files());
        assert_eq!(names, 3);
    }
}
