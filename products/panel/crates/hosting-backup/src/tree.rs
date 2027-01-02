use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use rustix::fs::{self as at, AtFlags, Dir, FileType, Gid, Mode, OFlags, RenameFlags, Uid};
use rustix::io::Errno;
use tar::{Builder, Entry, EntryType, Header};

use crate::room::{self, Room, Sparing};
use crate::seal::Hashing;

const PERMISSIONS: u32 = 0o777;
const RESTORED: u32 = 0o775;
const LINK_MODE: u32 = 0o777;
const SHOWN_MAX: usize = 256;
const WHOLE_MAX: usize = 4096;
const NAME_MAX: usize = 255;
const ASIDE: &str = ".before-restore-";
const ASIDE_TRIES: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    uid: u32,
    gid: u32,
    mode: u32,
}

impl Placement {
    pub(crate) fn of(dir: &OwnedFd, mode: u32) -> io::Result<Self> {
        let stat = at::fstat(dir)?;
        Ok(Self {
            uid: stat.st_uid,
            gid: stat.st_gid,
            mode,
        })
    }

    pub(crate) fn of_account(
        home: &OwnedFd,
        mode: u32,
        primary_group: impl FnOnce(u32) -> io::Result<u32>,
    ) -> io::Result<Self> {
        let uid = at::fstat(home)?.st_uid;
        Ok(Self {
            uid,
            gid: primary_group(uid)?,
            mode,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Links {
    Kept,
    LeftOut,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Packed {
    pub(crate) entries: u64,
    pub(crate) files: u64,
    pub(crate) left_out: u64,
    left_out_first: Option<PathBuf>,
}

impl Packed {
    fn add(&mut self, name: &OsStr, below: Self) {
        self.entries += below.entries;
        self.files += below.files;
        self.left_out += below.left_out;
        if self.left_out_first.is_none() {
            let first = below.left_out_first;
            self.left_out_first = first.map(|first| Path::new(name).join(first));
        }
    }

    fn leave_out(&mut self, name: &OsStr) {
        self.left_out += 1;
        self.left_out_first
            .get_or_insert_with(|| PathBuf::from(name));
    }

    pub(crate) fn left_out_first(&self) -> Option<String> {
        self.left_out_first.as_deref().map(shown)
    }
}

pub(crate) fn shown(path: &Path) -> String {
    printable(path, SHOWN_MAX)
}

pub(crate) fn whole(path: &Path) -> String {
    printable(path, WHOLE_MAX)
}

fn printable(path: &Path, most: usize) -> String {
    let mut shown = String::new();
    for sign in path.to_string_lossy().chars() {
        let sign = if is_unprintable(sign) {
            char::REPLACEMENT_CHARACTER
        } else {
            sign
        };
        if shown.len() + sign.len_utf8() > most {
            break;
        }
        shown.push(sign);
    }
    shown
}

fn is_unprintable(sign: char) -> bool {
    sign.is_control()
        || matches!(
            sign,
            '\u{61c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
        )
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn reading() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

fn creating() -> OFlags {
    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

pub(crate) fn owner(dir: &OwnedFd) -> io::Result<u32> {
    Ok(at::fstat(dir)?.st_uid)
}

pub(crate) fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    Ok(at::open(path, directory(), Mode::empty())?)
}

pub(crate) fn open_file(path: &Path) -> io::Result<File> {
    Ok(File::from(at::open(path, reading(), Mode::empty())?))
}

pub(crate) fn create_file(path: &Path, owner: u32) -> io::Result<File> {
    let file = create_private(path)?;
    if file.metadata()?.uid() != owner {
        fchown(&file, Some(owner), None)?;
    }
    Ok(file)
}

pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    Ok(File::from(at::open(
        path,
        creating(),
        Mode::RUSR | Mode::WUSR,
    )?))
}

pub(crate) fn scratch(path: &Path) -> io::Result<File> {
    let file = File::from(at::open(
        path,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    std::fs::remove_file(path)?;
    Ok(file)
}

pub(crate) fn descend(
    base: &OwnedFd,
    relative: &Path,
    create: Option<Placement>,
) -> io::Result<Option<OwnedFd>> {
    let mut current = base.try_clone()?;
    for name in names(relative)? {
        current = match at::openat(&current, name, directory(), Mode::empty()) {
            Ok(next) => next,
            Err(Errno::NOENT) => {
                let Some(placement) = create else {
                    return Ok(None);
                };
                entered(&current, name, placement)?
            }
            Err(error) => return Err(error.into()),
        };
    }
    Ok(Some(current))
}

fn entered(parent: &OwnedFd, name: &OsStr, placement: Placement) -> io::Result<OwnedFd> {
    let (dir, made) = make_dir(parent, name)?;
    if made {
        settle(&dir, placement.uid, placement.gid, placement.mode)?;
    }
    Ok(OwnedFd::from(dir))
}

fn make_dir(parent: &OwnedFd, name: &OsStr) -> io::Result<(File, bool)> {
    let made = match at::mkdirat(parent, name, Mode::RWXU) {
        Ok(()) => true,
        Err(Errno::EXIST) => false,
        Err(error) => return Err(error.into()),
    };
    let dir = at::openat(parent, name, directory(), Mode::empty())?;
    Ok((File::from(dir), made))
}

pub(crate) fn names(relative: &Path) -> io::Result<Vec<&OsStr>> {
    relative
        .components()
        .map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a plain relative path", relative.display()),
            )),
        })
        .collect()
}

pub(crate) fn pack<W: Write>(
    builder: &mut Builder<W>,
    dir: &OwnedFd,
    prefix: &Path,
    owner: u32,
    links: Links,
) -> io::Result<Packed> {
    let mut packed = Packed::default();
    for name in listing(dir)? {
        let path = prefix.join(&name);
        let Some(stat) = lookup(dir, &name)? else {
            continue;
        };
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => {
                let Some(child) = opened(at::openat(dir, &name, directory(), Mode::empty()))?
                else {
                    continue;
                };
                let child = File::from(child);
                let meta = child.metadata()?;
                let mut header = header(EntryType::Directory, &meta, 0);
                builder.append_data(&mut header, &path, io::empty())?;
                packed.entries += 1;
                let below = pack(builder, &OwnedFd::from(child), &path, owner, links)?;
                packed.add(&name, below);
            }
            FileType::RegularFile => {
                let Some(file) = opened(at::openat(dir, &name, reading(), Mode::empty()))? else {
                    continue;
                };
                let file = File::from(file);
                let meta = file.metadata()?;
                if !meta.is_file() {
                    continue;
                }
                if meta.uid() != owner {
                    packed.leave_out(&name);
                    continue;
                }
                let size = meta.len();
                let mut header = header(EntryType::Regular, &meta, size);
                let exact = file.take(size).chain(io::repeat(0)).take(size);
                builder.append_data(&mut header, &path, exact)?;
                packed.entries += 1;
                packed.files += 1;
            }
            _ if links == Links::LeftOut => packed.leave_out(&name),
            FileType::Symlink => {
                let Some(target) = opened(at::readlinkat(dir, &name, Vec::new()))? else {
                    continue;
                };
                let target = PathBuf::from(OsStr::from_bytes(target.as_bytes()));
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Symlink);
                header.set_mode(LINK_MODE);
                header.set_mtime(u64::try_from(stat.st_mtime).unwrap_or(0));
                header.set_uid(0);
                header.set_gid(0);
                header.set_size(0);
                builder.append_link(&mut header, &path, &target)?;
                packed.entries += 1;
            }
            _ => {}
        }
    }
    Ok(packed)
}

pub(crate) fn append_file<W: Write>(
    builder: &mut Builder<W>,
    path: &Path,
    file: File,
) -> io::Result<String> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    let size = meta.len();
    let mut header = header(EntryType::Regular, &meta, size);
    let mut hashing = Hashing::new(file.take(size));
    let exact = (&mut hashing).chain(io::repeat(0)).take(size);
    builder.append_data(&mut header, path, exact)?;
    Ok(hashing.finish().1)
}

pub(crate) fn append_bytes<W: Write>(
    builder: &mut Builder<W>,
    path: &Path,
    bytes: &[u8],
    mtime: u64,
) -> io::Result<()> {
    let mut header = Header::new_gnu();
    header.set_entry_type(EntryType::Regular);
    header.set_mode(0o644);
    header.set_mtime(mtime);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    builder.append_data(&mut header, path, bytes)
}

pub(crate) fn unpack<R: Read>(
    entry: &mut Entry<'_, R>,
    base: &OwnedFd,
    relative: &Path,
    placement: Placement,
    room: Room,
    aside: &mut Aside<'_>,
) -> io::Result<bool> {
    room.left_on(base)?;
    let parts = names(relative)?;
    let Some((last, parents)) = parts.split_last() else {
        return Ok(false);
    };
    let parents: PathBuf = parents.iter().collect();
    let Some(parent) = descend(base, &parents, Some(placement))? else {
        return Ok(false);
    };
    let kind = entry.header().entry_type();
    let mode = entry.header().mode()? & RESTORED;
    let mtime = entry.header().mtime()?;
    match kind {
        EntryType::Directory => {
            let found = lookup(&parent, last)?.map(|stat| FileType::from_raw_mode(stat.st_mode));
            if found.is_some_and(|kind| kind != FileType::Directory) {
                at::unlinkat(&parent, *last, AtFlags::empty())?;
            }
            let (dir, _) = make_dir(&parent, last)?;
            settle(&dir, placement.uid, placement.gid, mode)?;
        }
        EntryType::Regular => {
            clear(&parent, last, relative, aside)?;
            let file = File::from(at::openat(
                &parent,
                *last,
                creating(),
                Mode::RUSR | Mode::WUSR,
            )?);
            settle(&file, placement.uid, placement.gid, 0o600)?;
            io::copy(entry, &mut Sparing::new(&file, room, || room::free(&file)))?;
            file.set_permissions(Permissions::from_mode(mode))?;
            if let Some(modified) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(mtime)) {
                file.set_modified(modified)?;
            }
        }
        EntryType::Symlink => {
            let Some(target) = entry.link_name()? else {
                return Ok(false);
            };
            clear(&parent, last, relative, aside)?;
            at::symlinkat(target.as_ref(), &parent, *last)?;
            let stat = at::statat(&parent, *last, AtFlags::SYMLINK_NOFOLLOW)?;
            if stat.st_uid != placement.uid || stat.st_gid != placement.gid {
                at::chownat(
                    &parent,
                    *last,
                    Some(Uid::from_raw(placement.uid)),
                    Some(Gid::from_raw(placement.gid)),
                    AtFlags::SYMLINK_NOFOLLOW,
                )?;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn settle(file: &File, uid: u32, gid: u32, mode: u32) -> io::Result<()> {
    let meta = file.metadata()?;
    if meta.uid() != uid || meta.gid() != gid {
        fchown(file, Some(uid), Some(gid))?;
    }
    file.set_permissions(Permissions::from_mode(mode))
}

fn clear(parent: &OwnedFd, name: &OsStr, relative: &Path, aside: &mut Aside<'_>) -> io::Result<()> {
    match lookup(parent, name)?.map(|stat| FileType::from_raw_mode(stat.st_mode)) {
        None => Ok(()),
        Some(FileType::Directory) => {
            aside.refuse_a_root(relative)?;
            match at::unlinkat(parent, name, AtFlags::REMOVEDIR) {
                Err(Errno::NOTEMPTY | Errno::EXIST) => aside.take(parent, name),
                removed => Ok(removed?),
            }
        }
        Some(_) => Ok(at::unlinkat(parent, name, AtFlags::empty())?),
    }
}

pub(crate) struct Aside<'d> {
    day: &'d str,
    roots: &'d [PathBuf],
    pub(crate) name: Option<OsString>,
}

impl<'d> Aside<'d> {
    pub(crate) fn on(day: &'d str) -> Self {
        Self::among(day, &[])
    }

    pub(crate) fn among(day: &'d str, roots: &'d [PathBuf]) -> Self {
        Self {
            day,
            roots,
            name: None,
        }
    }

    fn refuse_a_root(&self, relative: &Path) -> io::Result<()> {
        let Some(below) = self
            .roots
            .iter()
            .find_map(|root| root.strip_prefix(relative).ok())
        else {
            return Ok(());
        };
        let whose = if below.as_os_str().is_empty() {
            "this directory is the document root of another site".to_owned()
        } else {
            format!(
                "the document root of another site is in this directory, at {}",
                shown(below)
            )
        };
        Err(io::Error::other(format!(
            "{whose}, and the backup holds a file or a link in its place; give that site another document root, or download the backup and put its files back without this one"
        )))
    }

    fn take(&mut self, parent: &OwnedFd, name: &OsStr) -> io::Result<()> {
        for attempt in 1..=ASIDE_TRIES {
            let free = aside_of(name, self.day, attempt);
            match at::renameat_with(parent, name, parent, &free, RenameFlags::NOREPLACE) {
                Ok(()) => {
                    self.name = Some(free);
                    return Ok(());
                }
                Err(Errno::EXIST) => {}
                Err(error) => return Err(unmoved(error)),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("a directory is in the way, and {ASIDE_TRIES} were moved aside before it"),
        ))
    }
}

fn unmoved(error: Errno) -> io::Error {
    let reason = io::Error::from(error);
    if !matches!(error, Errno::INVAL | Errno::XDEV) {
        return reason;
    }
    io::Error::new(
        reason.kind(),
        format!(
            "this directory is in the way, and the panel cannot move it aside on its file system; move it to another place yourself and restore again ({reason})"
        ),
    )
}

fn aside_of(name: &OsStr, day: &str, attempt: u32) -> OsString {
    let mut suffix = format!("{ASIDE}{day}");
    if attempt > 1 {
        suffix.push_str(&format!("-{attempt}"));
    }
    let name = name.as_bytes();
    let most = NAME_MAX.saturating_sub(suffix.len());
    let kept = if name.len() <= most {
        name.len()
    } else {
        (most.saturating_sub(3)..=most)
            .rev()
            .find(|end| name[*end] & 0xc0 != 0x80)
            .unwrap_or(most)
    };
    let mut aside = OsStr::from_bytes(&name[..kept]).to_owned();
    aside.push(suffix);
    aside
}

fn lookup(dir: &OwnedFd, name: &OsStr) -> io::Result<Option<at::Stat>> {
    match at::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn opened<T>(result: Result<T, Errno>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn listing(dir: &OwnedFd) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(OsStr::from_bytes(name).to_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn header(kind: EntryType, meta: &Metadata, size: u64) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(meta.mode() & PERMISSIONS);
    header.set_mtime(u64::try_from(meta.mtime()).unwrap_or(0));
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(size);
    header
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;

    use tar::Archive;

    use super::*;
    use crate::room::ROOM;

    const DAY: &str = "2027-01-02";

    fn uid(path: &Path) -> u32 {
        fs::metadata(path).unwrap().uid()
    }

    fn packed(root: &Path, owner: u32) -> Vec<(String, EntryType, Vec<u8>)> {
        let dir = open_dir(root).unwrap();
        let mut builder = Builder::new(Vec::new());
        pack(&mut builder, &dir, Path::new("files"), owner, Links::Kept).unwrap();
        let bytes = builder.into_inner().unwrap();
        let mut archive = Archive::new(bytes.as_slice());
        archive
            .entries()
            .unwrap()
            .map(|entry| {
                let mut entry = entry.unwrap();
                let path = entry.path().unwrap().display().to_string();
                let kind = entry.header().entry_type();
                let mut content = Vec::new();
                if kind == EntryType::Symlink {
                    content = entry
                        .link_name_bytes()
                        .map(|link| link.into_owned())
                        .unwrap_or_default();
                } else {
                    entry.read_to_end(&mut content).unwrap();
                }
                (path, kind, content)
            })
            .collect()
    }

    #[test]
    fn a_home_places_what_is_restored_in_the_primary_group_of_its_owner_whatever_its_own_group() {
        let site = tempfile::tempdir().unwrap();
        let home = open_dir(site.path()).unwrap();
        let owner = uid(site.path());
        let own_group = fs::metadata(site.path()).unwrap().gid();
        let primary = own_group + 1;
        let placement = Placement::of_account(&home, 0o755, |uid| {
            assert_eq!(uid, owner);
            Ok(primary)
        })
        .unwrap();
        assert_eq!(
            placement,
            Placement {
                uid: owner,
                gid: primary,
                mode: 0o755
            }
        );
        let unknown = Placement::of_account(&home, 0o755, |uid| {
            Err(io::Error::other(format!("{uid} is no account")))
        })
        .unwrap_err();
        assert!(unknown.to_string().contains("no account"), "{unknown}");
    }

    #[test]
    fn a_tree_is_packed_in_order_with_its_links_kept_as_links_and_never_followed() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("shadow"), "secret").unwrap();
        let site = tempfile::tempdir().unwrap();
        fs::create_dir(site.path().join("css")).unwrap();
        fs::write(site.path().join("css/site.css"), "body {}").unwrap();
        fs::write(site.path().join("index.html"), "<h1>a</h1>").unwrap();
        symlink(outside.path(), site.path().join("escape")).unwrap();
        symlink(outside.path().join("shadow"), site.path().join("shadow")).unwrap();
        let entries = packed(site.path(), uid(site.path()));
        let listed: Vec<(&str, EntryType)> = entries
            .iter()
            .map(|(path, kind, _)| (path.as_str(), *kind))
            .collect();
        assert_eq!(
            listed,
            [
                ("files/css", EntryType::Directory),
                ("files/css/site.css", EntryType::Regular),
                ("files/escape", EntryType::Symlink),
                ("files/index.html", EntryType::Regular),
                ("files/shadow", EntryType::Symlink),
            ]
        );
        assert_eq!(entries[1].2, b"body {}");
        assert_eq!(entries[3].2, b"<h1>a</h1>");
        assert!(
            entries
                .iter()
                .all(|(_, _, content)| content.as_slice() != b"secret")
        );
    }

    #[test]
    fn an_unpacked_tree_replaces_files_restores_links_and_refuses_to_climb() {
        let site = tempfile::tempdir().unwrap();
        fs::create_dir(site.path().join("css")).unwrap();
        fs::write(site.path().join("css/site.css"), "body {}").unwrap();
        fs::write(site.path().join("index.html"), "<h1>a</h1>").unwrap();
        symlink("index.html", site.path().join("home.html")).unwrap();
        let dir = open_dir(site.path()).unwrap();
        let mut builder = Builder::new(Vec::new());
        pack(
            &mut builder,
            &dir,
            Path::new("files"),
            uid(site.path()),
            Links::Kept,
        )
        .unwrap();
        let bytes = builder.into_inner().unwrap();

        fs::write(site.path().join("index.html"), "<h1>b</h1>").unwrap();
        fs::remove_dir_all(site.path().join("css")).unwrap();
        fs::remove_file(site.path().join("home.html")).unwrap();
        fs::write(site.path().join("home.html"), "not a link").unwrap();
        let placement = Placement::of(&dir, 0o755).unwrap();
        let mut archive = Archive::new(bytes.as_slice());
        let mut restored = 0;
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            let relative = path.strip_prefix("files").unwrap().to_owned();
            let mut aside = Aside::on(DAY);
            if unpack(&mut entry, &dir, &relative, placement, ROOM, &mut aside).unwrap() {
                restored += 1;
            }
        }
        assert_eq!(restored, 4);
        assert_eq!(
            fs::read_to_string(site.path().join("index.html")).unwrap(),
            "<h1>a</h1>"
        );
        assert_eq!(
            fs::read_to_string(site.path().join("css/site.css")).unwrap(),
            "body {}"
        );
        assert_eq!(
            fs::read_link(site.path().join("home.html")).unwrap(),
            Path::new("index.html")
        );

        for climbing in ["../outside", "/etc/passwd", "./a"] {
            assert!(names(Path::new(climbing)).is_err(), "{climbing}");
        }
        assert!(
            descend(&dir, Path::new("home.html"), None).is_err(),
            "a link is never descended"
        );
        assert!(descend(&dir, Path::new("absent"), None).unwrap().is_none());
    }

    #[test]
    fn a_directory_that_appeared_meanwhile_is_entered_as_it_is_and_a_link_is_refused() {
        let site = tempfile::tempdir().unwrap();
        let base = open_dir(site.path()).unwrap();
        let placement = Placement::of(&base, 0o755).unwrap();
        let mode = |name: &str| fs::metadata(site.path().join(name)).unwrap().mode() & 0o7777;

        entered(&base, OsStr::new("fresh"), placement).unwrap();
        assert_eq!(mode("fresh"), 0o755);

        fs::create_dir(site.path().join("css")).unwrap();
        fs::set_permissions(site.path().join("css"), Permissions::from_mode(0o700)).unwrap();
        entered(&base, OsStr::new("css"), placement).unwrap();
        assert_eq!(mode("css"), 0o700);

        symlink("css", site.path().join("link")).unwrap();
        fs::write(site.path().join("file"), "a file").unwrap();
        for refused in ["link", "file"] {
            assert!(
                entered(&base, OsStr::new(refused), placement).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_file_of_another_owner_is_never_packed_whatever_its_links() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("shadow"), "secret").unwrap();
        let site = tempfile::tempdir().unwrap();
        fs::write(site.path().join("index.html"), "<h1>a</h1>").unwrap();
        fs::hard_link(outside.path().join("shadow"), site.path().join("linked")).unwrap();
        let own = uid(site.path());

        let foreign = packed(site.path(), own.wrapping_add(1));
        assert!(foreign.is_empty(), "{foreign:?}");

        fs::remove_file(outside.path().join("shadow")).unwrap();
        let alone = packed(site.path(), own.wrapping_add(1));
        assert!(
            alone.iter().all(|(path, _, content)| path != "files/linked"
                && content.as_slice() != b"secret"),
            "{alone:?}"
        );

        let owned = packed(site.path(), own);
        assert!(owned.contains(&(
            "files/linked".to_owned(),
            EntryType::Regular,
            b"secret".to_vec()
        )));
        assert!(owned.iter().any(|(path, _, _)| path == "files/index.html"));
    }

    #[test]
    fn the_files_of_another_owner_are_counted_and_the_first_on_the_way_is_named() {
        let site = tempfile::tempdir().unwrap();
        fs::create_dir(site.path().join("css")).unwrap();
        fs::write(site.path().join("css/site.css"), "body {}").unwrap();
        fs::write(site.path().join("index.html"), "<h1>a</h1>").unwrap();
        symlink("index.html", site.path().join("home.html")).unwrap();
        let _socket = UnixListener::bind(site.path().join("app.sock")).unwrap();
        let dir = open_dir(site.path()).unwrap();
        let own = uid(site.path());
        let counted = |owner: u32, links: Links| {
            let mut builder = Builder::new(Vec::new());
            let packed = pack(&mut builder, &dir, Path::new("files"), owner, links).unwrap();
            let first = packed.left_out_first();
            (packed.entries, packed.files, packed.left_out, first)
        };
        assert_eq!(counted(own, Links::Kept), (4, 2, 0, None));
        let first = Some("app.sock".to_owned());
        assert_eq!(counted(own, Links::LeftOut), (3, 2, 2, first));
        let first = Some("css/site.css".to_owned());
        let other = own.wrapping_add(1);
        assert_eq!(counted(other, Links::Kept), (2, 0, 2, first));
    }

    #[test]
    fn a_directory_in_the_way_is_moved_aside_under_a_free_name_and_no_link_is_followed() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("shadow"), "secret").unwrap();
        let site = tempfile::tempdir().unwrap();
        let parent = open_dir(site.path()).unwrap();
        let name = OsStr::new("current");
        let first = "current.before-restore-2027-01-02";
        let second = "current.before-restore-2027-01-02-2";
        let fill = |text: &str| {
            fs::create_dir(site.path().join(name)).unwrap();
            fs::write(site.path().join(name).join("own.txt"), text).unwrap();
        };
        let read = |dir: &str| fs::read_to_string(site.path().join(dir).join("own.txt")).unwrap();

        fs::create_dir(site.path().join(name)).unwrap();
        let mut aside = Aside::on(DAY);
        clear(&parent, name, Path::new(name), &mut aside).unwrap();
        assert_eq!(aside.name, None);

        fill("one");
        clear(&parent, name, Path::new(name), &mut aside).unwrap();
        assert_eq!(aside.name.as_deref(), Some(OsStr::new(first)));
        assert_eq!(read(first), "one");

        fs::remove_dir_all(site.path().join(first)).unwrap();
        symlink(outside.path(), site.path().join(first)).unwrap();
        fill("two");
        clear(&parent, name, Path::new(name), &mut aside).unwrap();
        assert_eq!(aside.name.as_deref(), Some(OsStr::new(second)));
        assert_eq!(read(second), "two");
        assert_eq!(
            fs::read_link(site.path().join(first)).unwrap(),
            outside.path()
        );

        symlink(outside.path(), site.path().join(name)).unwrap();
        clear(&parent, name, Path::new(name), &mut Aside::on(DAY)).unwrap();
        assert!(fs::symlink_metadata(site.path().join(name)).is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_directory_its_file_system_cannot_move_is_left_to_the_administrator() {
        for (error, is_explained) in [
            (Errno::INVAL, true),
            (Errno::XDEV, true),
            (Errno::ACCESS, false),
        ] {
            let bare = io::Error::from(error);
            let told = unmoved(error);
            assert_eq!(told.kind(), bare.kind());
            let text = told.to_string();
            assert!(text.contains(&bare.to_string()), "{text}");
            assert_eq!(text.contains("move it to another place"), is_explained);
        }
    }

    #[test]
    fn a_name_that_grows_too_long_is_cut_between_its_letters() {
        for (name, attempt, kept) in [
            ("a".repeat(229), 1, 229),
            ("a".repeat(255), 1, 229),
            ("a".repeat(255), 12, 226),
            ("я".repeat(127), 1, 228),
        ] {
            let aside = aside_of(OsStr::new(&name), DAY, attempt);
            let aside = aside.to_str().unwrap();
            assert!(aside.len() <= NAME_MAX, "{aside}");
            assert_eq!(aside.find(ASIDE), Some(kept), "{aside}");
        }
    }

    #[test]
    fn a_path_is_shown_without_what_cannot_be_printed_and_no_longer_than_its_limit() {
        let odd = OsStr::from_bytes(b"a\nb\x1b[0m\xff\xe2\x80\xaegpj.txt");
        assert_eq!(
            shown(Path::new(odd)),
            "a\u{fffd}b\u{fffd}[0m\u{fffd}\u{fffd}gpj.txt"
        );
        assert_eq!(shown(Path::new(&"я".repeat(200))), "я".repeat(128));
        assert_eq!(shown(Path::new(&"€".repeat(200))), "€".repeat(85));
    }

    #[test]
    fn an_unpacked_entry_never_carries_the_other_write_bit() {
        let site = tempfile::tempdir().unwrap();
        fs::create_dir(site.path().join("shared")).unwrap();
        fs::write(site.path().join("shared/open.txt"), "open").unwrap();
        fs::set_permissions(
            site.path().join("shared/open.txt"),
            Permissions::from_mode(0o666),
        )
        .unwrap();
        fs::set_permissions(site.path().join("shared"), Permissions::from_mode(0o777)).unwrap();
        let dir = open_dir(site.path()).unwrap();
        let mut builder = Builder::new(Vec::new());
        pack(
            &mut builder,
            &dir,
            Path::new("files"),
            uid(site.path()),
            Links::Kept,
        )
        .unwrap();
        let bytes = builder.into_inner().unwrap();

        let target = tempfile::tempdir().unwrap();
        let base = open_dir(target.path()).unwrap();
        let placement = Placement::of(&base, 0o755).unwrap();
        let mut archive = Archive::new(bytes.as_slice());
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            let relative = path.strip_prefix("files").unwrap().to_owned();
            let mut aside = Aside::on(DAY);
            assert!(unpack(&mut entry, &base, &relative, placement, ROOM, &mut aside).unwrap());
            assert_eq!(aside.name, None);
        }
        let mode = |path: &str| fs::metadata(target.path().join(path)).unwrap().mode() & 0o7777;
        assert_eq!(mode("shared"), 0o775);
        assert_eq!(mode("shared/open.txt"), 0o664);
    }
}
