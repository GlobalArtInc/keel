#!/usr/bin/env bash
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: hack/iso/lvm-disk.sh <out.raw>; makes a disk that holds LVM without a partition table, as root" >&2
  exit 2
fi

truncate -s 8G "$1"
device=$(losetup --find --show "$1")
trap 'losetup --detach "$device"' EXIT
pvcreate --quiet "$device"
vgcreate --quiet keel_iso_data "$device"
lvcreate --quiet --yes --size 1G --name data keel_iso_data
mkfs.ext4 -q /dev/keel_iso_data/data
vgchange --quiet --activate n keel_iso_data
