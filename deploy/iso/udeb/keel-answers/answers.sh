# shellcheck shell=dash
ANSWERS_MEDIUM=/dev/disk/by-label/KEELANSWERS
ANSWERS_STATE=/var/lib/keel-answers
# shellcheck disable=SC2034
HELD=$ANSWERS_STATE/held
SHIPPED=/preseed.cfg
MEBIBYTE_SECTORS=2048
ZERO_MEBIBYTE=30e14955ebf1352266dc2ff8067e68104607e750abb9d3b36582b8af909fcb58

plain_lines() {
  LC_ALL=C awk '
    { gsub(/\r/, "") }
    /^#/ || /^[ \t]*$/ { next }
    { sub(/^[ \t]+/, "") }
    /\\$/ {
      sub(/[ \t]*\\$/, "")
      start = open ? start " " $0 : $0
      open = 1
      next
    }
    open { $0 = start " " $0; open = 0 }
    /[\001-\010\013-\037\177]/ { exit 1 }
    !/^[a-z0-9][a-z0-9.+-]*[ \t]+[A-Za-z0-9][A-Za-z0-9.+_-]*\/[A-Za-z0-9.+_\/-]+[ \t]+(string|password|boolean|select|multiselect|note|text|title|error|seen)([ \t]|$)/ { exit 1 }
    { print }
    END { if (open) exit 1 }
  ' "$1"
}

held_question() {
  case $1 in
    partman*|grub*|lvmcfg/*|mdcfg/*|nobootloader/*|rescue/*|debconf/*|preseed/*|auto-install/*) return 0 ;;
    *confirm*|*device_remove*|*erase*|*wipe*|*_command) return 0 ;;
  esac
  return 1
}

questions_of() {
  awk '{ print $2 }' "$1" | sort -u
}

values_of() {
  awk -v question="$1" '$2 == question && $3 != "seen" { $1 = $2 = $3 = ""; print }' "$2"
}

split_lines() {
  : >"$2"
  : >"$3"
  while IFS= read -r line; do
    question=$(printf '%s\n' "$line" | awk '{ print $2 }')
    if held_question "$question"; then
      printf '%s\n' "$line" >>"$3"
    else
      printf '%s\n' "$line" >>"$2"
    fi
  done <"$1"
}

forget() {
  if [ ! -f "$1" ]; then
    return 0
  fi
  for question in $(questions_of "$1"); do
    db_reset "$question" || logger -t keel-answers "$question was not set"
    db_fset "$question" seen false || logger -t keel-answers "$question was not asked"
  done
  debconf-set-selections "$SHIPPED" || logger -t keel-answers "$SHIPPED was not read again"
}

disk_of() {
  node=$(readlink -f "$1") || return 1
  entry=$(readlink -f "/sys/class/block/$(basename "$node")") || return 1
  if [ ! -d "$entry" ]; then
    return 1
  fi
  if [ -f "$entry/partition" ]; then
    entry=$(dirname "$entry")
  fi
  basename "$entry"
}

can_be_attached() {
  case $1 in
    sr*) return 0 ;;
  esac
  if [ "$(cat "/sys/block/$1/removable" 2>/dev/null)" = 1 ]; then
    return 0
  fi
  readlink -f "/sys/block/$1" | grep -q '/usb[0-9]'
}

answers_disk() {
  if [ ! -e "$ANSWERS_MEDIUM" ]; then
    return 1
  fi
  found=$(disk_of "$ANSWERS_MEDIUM") || return 1
  if ! can_be_attached "$found"; then
    return 1
  fi
  printf '%s\n' "$found"
}

install_disk() {
  mounted=$(awk '$2 == "/cdrom" { print $1 }' /proc/mounts | tail -n 1)
  if [ -z "$mounted" ]; then
    return 1
  fi
  disk_of "$mounted"
}

writable_disks() {
  answers=$(answers_disk) || answers=""
  install=$(install_disk) || install=""
  for entry in /sys/block/*; do
    name=${entry##*/}
    case $name in
      loop*|ram*|zram*|sr*|fd*|mtd*|mmcblk*boot*|mmcblk*rpmb) continue ;;
    esac
    if [ "$name" = "$answers" ] || [ "$name" = "$install" ]; then
      continue
    fi
    if [ "$(cat "$entry/size" 2>/dev/null)" = 0 ] || [ "$(cat "$entry/hidden" 2>/dev/null)" = 1 ]; then
      continue
    fi
    printf '%s\n' "$name"
  done
}

node_of() {
  printf '/dev/%s\n' "$1" | tr '!' '/'
}

zeroed() {
  sum=$(dd if="$1" bs=512 skip="$2" count="$MEBIBYTE_SECTORS" 2>/dev/null | sha256sum | cut -d ' ' -f 1)
  [ "$sum" = "$ZERO_MEBIBYTE" ]
}

not_blank() {
  for part in "/sys/block/$1"/*/partition; do
    if [ -e "$part" ]; then
      echo "$1 has partitions"
      return 0
    fi
  done
  for holder in "/sys/block/$1"/holders/*; do
    if [ -e "$holder" ]; then
      echo "$1 is in use by ${holder##*/}"
      return 0
    fi
  done
  sectors=$(cat "/sys/block/$1/size" 2>/dev/null)
  case $sectors in
    ''|*[!0-9]*)
      echo "the size of $1 cannot be read"
      return 0
      ;;
  esac
  device=$(node_of "$1")
  if [ ! -b "$device" ] || [ "$sectors" -lt $((2 * MEBIBYTE_SECTORS)) ]; then
    echo "$1 cannot be checked"
    return 0
  fi
  if ! zeroed "$device" 0 || ! zeroed "$device" $((sectors - MEBIBYTE_SECTORS)); then
    echo "$1 is not empty, or cannot be read"
    return 0
  fi
  return 1
}
