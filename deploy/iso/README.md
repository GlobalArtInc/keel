# The installation ISO

The ISO installs Debian 13 and then Keel on an empty server. It is the official netinst image of
Debian with four more installer steps and another boot menu; the boot loader, the kernel and the
packages stay as Debian signed them, so Secure Boot works. Keel itself is not in the image: the
installed server downloads the release you choose and verifies its signature.

This is a first version for trying it out. It is built by the workflow `Installation ISO` and is
not published on the release channel yet.

## Get it

Open a green run of `Installation ISO` on GitHub, sign in, and download the artifact
`keel-installer-iso`. It is a zip archive with `keel-installer-amd64.iso` and its SHA-256. The
artifact is kept for 14 days. With the GitHub CLI:

```sh
gh run download <run id> --repo GlobalArtInc/keel --name keel-installer-iso
sha256sum -c keel-installer-amd64.iso.sha256
```

Attach the ISO to a virtual machine, or write it to a USB stick:

```sh
dd if=keel-installer-amd64.iso of=/dev/<the stick> bs=4M conv=fsync
```

## What the server needs

- an `x86_64` processor, BIOS or UEFI;
- 2 GB of memory and a disk of 20 GB, more for real sites or containers;
- a network with access to the internet: `deb.debian.org`, `security.debian.org` and
  `dl.globalart.hu`. DHCP is tried first, and the installer asks for an address when it fails.

In a virtual machine put the disk before the CD in the boot order, or detach the ISO after the
installation.

The boot menu starts the graphical installer after 30 seconds. The same questions can be answered in
text mode, or over the first serial port at 115200.

## What it asks

1. The network, only when DHCP fails or there are several network cards.
2. The name of the server.
3. The password of root, twice. It cannot be empty, and no other account is made.
4. The products: `panel`, `dns`, `containers`, `kube`. At least one.
5. The version: the newest release, the newest test release, or a number typed by hand.
6. The SSH key of root, or an `https://` address that returns it. It may stay empty.
7. Whether root may sign in over SSH with the password. The answer is No unless you change it.
8. The disk, on the screens of Debian: the way to partition, the disk, and the confirmation. Nothing
   is written before the last one, `Write the changes to disks?`. On a BIOS server with several disks
   Debian also asks which one gets the boot loader.

The language is English, the keyboard is US and the time zone is UTC.

After the restart the server installs Keel by itself. The console shows the step, and then the
address of the panel, the one-time link that creates the first administrator and the fingerprint of
the certificate. The link changes when Keel restarts, and the console follows. It disappears once an
administrator exists.

## When something goes wrong

- **No network, or the channel does not answer.** The console says what is wrong and the server tries
  again every 30 seconds.
- **The installation failed**, for example because the chosen version has no such product. Sign in on
  the console as root and run `keel-setup retry`. Another choice goes on the same line:

  ```sh
  keel-setup retry --products panel --channel beta
  keel-setup retry --products panel --version 0.6.0
  ```

  It repairs interrupted packages and removes what the unfinished installation left. It refuses when
  Keel is installed, when Keel has an administrator, and when PostgreSQL cannot tell whether it has one.
- **The link is needed again.** `keel-setup link` prints it, also as `ssh root@<server> keel-setup link`.
- **The log.** `journalctl -u keel-setup`.

`keel containers setup` is still a command of its own: run it as root when you chose `containers`.

## Without questions

Attach a second medium with the label `KEELANSWERS` and a file `answers.cfg`: a CD image, or a USB
stick with a FAT file system. A fixed disk with that label is refused. The installer reads the medium
before its first question. The file has the format of a Debian preseed, and what it does not answer is
asked as usual. [answers.example.cfg](answers.example.cfg) has every line needed; replace each
`@EDIT-ME@`, a file that still has one is refused. The name of the server is there twice: with
`netcfg/get_hostname` alone, a name from DHCP or from the reverse DNS of the address would win.

```sh
mkdir answers && cp answers.example.cfg answers/answers.cfg
xorriso -as mkisofs -V KEELANSWERS -r -o answers.iso answers
```

**The answers write to empty disks only.** The lines about partitions, the boot loader, commands and the
installer itself wait until the disks are found. They are used only when every disk of the server, other
than the installation media, has no partitions and nothing in its first and last megabyte, and when
`partman-auto/disk` names one of them. Otherwise the installer says which disk is not empty, drops these
lines and asks how to partition. So a medium left in a server does not erase it at the next restart.

On an empty server the file confirms the partitioning without a question. It holds the password of root,
so do not leave the medium around. `passwd/root-password-crypted` takes a hash instead.

## Build and check

`deploy/iso/build.sh <out.iso>` makes the image on Linux. `base.env` pins the version of Debian, its
checksum and the fingerprint of its signing key; all three are verified. `hack/check-iso.sh` checks the
scripts and the questions. `hack/iso/vm.py` boots the ISO in QEMU, installs from it and looks at the
result; the workflow runs it on UEFI with Secure Boot and on BIOS.
