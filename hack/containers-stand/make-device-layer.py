import sys
import tarfile

src, dst, major, minor = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])

with tarfile.open(src, "r") as si, tarfile.open(dst, "w") as so:
    for member in si.getmembers():
        if member.name in ("diskdev", "./diskdev"):
            continue
        extracted = si.extractfile(member) if member.isreg() else None
        so.addfile(member, extracted)
    node = tarfile.TarInfo("diskdev")
    node.type = tarfile.BLKTYPE
    node.mode = 0o666
    node.devmajor = major
    node.devminor = minor
    node.uid = 0
    node.gid = 0
    so.addfile(node)
