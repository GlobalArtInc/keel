#!/usr/bin/env bash
if [ -z "${BASH_VERSION:-}" ]; then
  echo "install.sh runs under bash: curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product <id>" >&2
  exit 2
fi
set -Eeuo pipefail

OPT=/opt/keel
ETC=/etc/keel
LIB=/var/lib/keel
RUN=/run/keel
UNIT_DIR=/etc/systemd/system
UNITS=(keel.service keel-privileged.service keel-update.path keel-update.service)
ENABLED_UNITS=(keel.service keel-privileged.service keel-update.path)
LINK_UNIT=keel-link.service
LINK=/usr/local/bin/keel
CERT=$LIB/tls/cert.pem
AGENT_POLICY=$ETC/agent.yaml
KERNEL_LISTEN=127.0.0.1:1500
DEFAULT_LISTEN=0.0.0.0:1500
DEFAULT_CHANNEL=stable
DEFAULT_CHANNEL_URL=https://dl.globalart.hu/keel/
ARCHIVE_TARGET=x86_64-linux-musl
RELEASE_KEY='ed25519 b3maEuYryi/YLJRRc810KxRsMEbIdsizi55QlKy0+cg= keel release key 2026-09-21'
ED25519_SPKI_PREFIX='\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'
UID_RANGE_START=100000
UID_RANGE_SIZE=65536
UID_RANGE_CEILING=4000000000
SUBID_FILES=(/etc/subuid /etc/subgid)
PG_SOCKET_DIR=/run/postgresql
PG_MIN_VERSION=150000
READY_TIMEOUT=${KEEL_INSTALL_READY_TIMEOUT:-90}
MANIFEST_MAX_BYTES=1048576
PANEL_PACKAGES=(nginx php-fpm php-curl php-gd php-intl php-mbstring php-mysql php-xml php-zip mariadb-server mariadb-client postfix dovecot-core dovecot-imapd dovecot-lmtpd dovecot-flatcurve vsftpd libpam-pwdfile)
PANEL_UNITS=(nginx.service mariadb.service postfix.service dovecot.service vsftpd.service)
PANEL_PHP_UNITS='php*-fpm.service'
PANEL_WWW=/var/www
PANEL_CERTS=/etc/ssl/keel
PANEL_CHALLENGES=/var/lib/keel-panel-acme
PANEL_DUMPS=/var/lib/keel-panel-dumps
PANEL_BACKUPS=/var/lib/keel-panel-backups
PANEL_TRANSFER=/var/lib/keel-panel-transfer
PANEL_UNIT_DROP_IN_DIR=$UNIT_DIR/keel.service.d
PANEL_UNIT_DROP_IN=$PANEL_UNIT_DROP_IN_DIR/keel-panel.conf
PANEL_POSTFIX_MAIN=/etc/postfix/main.cf
PANEL_POSTFIX_STOCK=(
  'virtual_mailbox_domains = $virtual_mailbox_maps'
  'virtual_mailbox_maps = '
  'virtual_alias_maps = $virtual_maps'
  'virtual_transport = virtual'
  'virtual_maps = '
)
PANEL_DOVECOT_DIR=/etc/dovecot
PANEL_MAIL_SPOOL=/var/mail
PANEL_MAIL_MAPS=/etc/postfix/keel
PANEL_MAIL_MAP_NAMES=(domains mailboxes aliases)
PANEL_MAIL_PASSWD_DIR=/etc/dovecot/keel
PANEL_MAIL_PASSWD=$PANEL_MAIL_PASSWD_DIR/keel-panel-passwd
PANEL_MAILDIRS=/var/lib/keel-panel-mail
PANEL_MAIL_USER=vmail
PANEL_MAIL_OWN_FILTER=/etc/keel-mail-filter/own-filter
PANEL_MAIL_DROP_IN=/etc/dovecot/conf.d/90-keel-panel.conf
PANEL_FTP_CONF=/etc/vsftpd.conf
PANEL_FTP_PAM=keel-panel-ftp
PANEL_PAM_DIR=/etc/pam.d
PANEL_FTP_DIR=/etc/vsftpd/keel
PANEL_FTP_PASSWD=$PANEL_FTP_DIR/keel-panel-passwd
PANEL_FTP_USERS=/etc/vsftpd/keel-users
DNS_PACKAGES=(bind9 bind9-utils bind9-dnsutils)
DNS_ZONES=/etc/bind/zones
DNS_INCLUDE_DIR=/etc/bind/keel
DNS_INDEX=$DNS_INCLUDE_DIR/keel-dns-zones.conf
DNS_NAMED_LOCAL=/etc/bind/named.conf.local
DNS_NAMED_UNIT=named.service
DNS_INCLUDE_LINE='include "/etc/bind/keel/keel-dns-zones.conf";'
VM_KVM=/dev/kvm
VM_INTERFACES=/sys/class/net
VM_OF_PROXMOX=/etc/pve
VM_PROXMOX_PACKAGES=(pve-manager proxmox-ve)
VM_LABELS=/dev/disk/by-label
VM_FSTAB=/etc/fstab
VM_VOLUME=/var/lib/keel-vm/local
VM_UNREADY='the server is not ready for machines yet: '
NOLOGIN=/usr/sbin/nologin
NODE_PRODUCTS=(containers)
NODE_AGENT_UNIT=keel-privileged.service
NODE_UNITS=("$NODE_AGENT_UNIT" "$LINK_UNIT")
NODE_DROP_IN_DIR=$UNIT_DIR/$NODE_AGENT_UNIT.d
NODE_DROP_IN=$NODE_DROP_IN_DIR/keel-node.conf
NODE_AGENT_TIMEOUT=30
NODE_MARK=$OPT/node
NODE_CONFIG=$ETC/node.yaml
NODE_STATE=/var/lib/keel-link
NODE_LOCK=/run/keel-install.lock
NODE_UPDATE=$OPT/node-update
OS_RELEASE=/etc/os-release
SYSTEMD_BOOTED=/run/systemd/system

here=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)
products=""
binary=""
channel=$DEFAULT_CHANNEL
channel_given=0
updates_channel=$DEFAULT_CHANNEL
updates_missed=""
channel_url=$DEFAULT_CHANNEL_URL
channel_url_unsafe='[^][A-Za-z0-9._~:/@%+=,;-]'
insecure_rehearsal_channel=0
requested_version=""
release_key_file=""
listen=$DEFAULT_LISTEN
listen_given=0
vm_storages=()
vm_bridges=()
vm_missing=""
vm_fault=""
node=0
node_panel=""
node_ca=""
node_key_file=""
node_kept=0
node_done=0
node_update=0
mail_unsigned=0
mail_filtered=0
node_resumed=0
node_switched=0
node_from=""
node_previous=none
yes=0
step="parsing the arguments"
tmp=""
unit_installed=0
opt_installed=0
link_installed=0
service_started=0
touched=0
db_created=0
install_curl=0
install_openssl=0
policy_written=0
products_prepared=0

usage() {
  cat <<EOF
usage: install.sh --product <id>[,<id>] [options]
       install.sh --node [--product <id>[,<id>]] --version <ver> --panel <host:port> --ca sha256:<hex> [options]

Installs keel on a clean Debian or Ubuntu host from the signed release channel:
the release manifest's Ed25519 signature is verified with the key embedded in
this script before anything is unpacked, then Postgres from the distribution
when no server answers on the unix socket, the role and database keel, the unix
user keel with the uid range the host agent may manage, $OPT, $ETC, $LIB, the
policy $AGENT_POLICY, the systemd units keel.service, keel-privileged.service,
keel-update.path and keel-update.service, and the enabled products. The unit
$LINK_UNIT comes along switched off: keel agent enroll enables it on a node. The first
administrator is created in the browser through the one-time setup link the
service prints at its first start; the installer prints that link.

A product that runs daemons on the host brings them: panel installs
${PANEL_PACKAGES[*]}
from the distribution, points postfix and dovecot at the virtual mailboxes and
vsftpd at the virtual FTP accounts the panel writes, prepares the roots of
$AGENT_POLICY it uses, and enables and starts
${PANEL_UNITS[*]} and $PANEL_PHP_UNITS.
Then keel panel setup mail installs rspamd, sets up the signer of the mail that
the programs of this server send and starts keel-mail-filter.service, unless the
server has a filter of its own; the rspamd.service of the package is masked.

A product that serves DNS brings bind: dns installs ${DNS_PACKAGES[*]}
from the distribution, creates $DNS_ZONES and $DNS_INCLUDE_DIR, an empty
$DNS_INDEX when there is none and the line $DNS_INCLUDE_LINE in
$DNS_NAMED_LOCAL when it is not there yet, checks the configuration with
named-checkconf -z, and enables and starts $DNS_NAMED_UNIT.

A product that runs machines prepares the server for them: vm needs Debian 13 with
$VM_KVM and runs keel vm setup, which installs libvirt and QEMU from trixie-backports,
holds them against upgrades and names the storages and the bridges in
$AGENT_POLICY. The XFS volume of a storage and the bridge are made by you, before
the installation or after it; the installer looks at them and says what is missing.
When keel vm setup stops, the panel is installed all the same, and the report ends
with the reason and the command that finishes the server.

With --node the server gets the host agent and the link to its panel alone: the
verified release, the unix user keel, an $AGENT_POLICY that grants the uid
range and what the products write themselves, ${NODE_UNITS[*]},
and no database, no panel and no open port. It has to be a clean Debian 13. The products
that work on a node: ${NODE_PRODUCTS[*]}. The last step is keel agent enroll, which
asks for the one-time key and waits until the node is approved in the panel. An
attempt that was cut off goes on when the same command is run again.

On a server that is a node already the same command with a newer --version updates
it: the key is not asked for, --panel and --ca have to be those of the node, and
when the new version does not start the server returns to the one it had. Update
the panel first, a node is never newer than its panel.

  --product <id>[,<id>]   product bundles to enable (required), for example demo
  --channel <name>        the release channel, stable or beta (default $DEFAULT_CHANNEL);
                          the panel takes its updates from the same channel; without it
                          --binary or --version with a pre-release (0.8.0-rc.1) sets beta
  --channel-url <url>     the release channel's address, https (default $DEFAULT_CHANNEL_URL)
  --insecure-rehearsal-channel
                          admit a plain http:// --channel-url for a rehearsal channel on a
                          network you trust, and write update.channel_url and
                          update.insecure_rehearsal_channel: true into $ETC/config.yaml;
                          never for a release channel
  --version <ver>         a version of the channel instead of its head
  --release-key <file>    a public key file in place of the embedded one, for a rehearsal channel
  --binary <path|url>     a keel binary or tar.zst artifact of the Build workflow, or an
                          https URL of either, in place of the channel; a .sha256 file next
                          to it is verified, the manifest signature is not
  --listen <addr:port>    listen address written to $ETC/config.yaml
                          (default $DEFAULT_LISTEN, every address of this server;
                          $KERNEL_LISTEN keeps the panel to the server itself)
  --storage <name>=<directory>
                          with vm: where the disks of machines go, a directory on an XFS
                          volume of its own; may be repeated. Without it the XFS volumes
                          mounted right under ${VM_VOLUME%/*} are taken
  --bridge <name>[:untagged][:<VLANs>]
                          with vm: a bridge machines join, such as br0:untagged:120,200-299;
                          may be repeated. Without it the only bridge with a network card is
  --node                  make this server a node of a panel that is installed elsewhere;
                          the panel shows the whole command when it invites a node
  --panel <host:port>     with --node: the address the node calls its panel at
  --ca sha256:<hex>       with --node: the fingerprint of the authority of the panel
  --key-file <file>       with --node: the file with the one-time key; without it the
                          terminal asks for the key
  --yes                   do not ask for confirmation
  -h, --help              print this text

Run as root.
EOF
}

say() {
  printf '%s\n' "$*"
}

begin() {
  step=$1
  say "==> $step"
}

fail() {
  say "install.sh: $1" >&2
  exit 1
}

on_error() {
  local code=$?
  trap - ERR
  if [ "$BASH_SUBSHELL" -eq 0 ]; then
    say "install.sh: failed during: $step (exit $code)" >&2
  fi
  exit "$code"
}

on_exit() {
  local code=$?
  trap - EXIT
  if [ "$node" -eq 1 ]; then
    on_node_exit "$code"
  fi
  if [ "$code" -ne 0 ]; then
    if [ "$service_started" -eq 1 ]; then
      systemctl stop "${UNITS[@]}" >/dev/null 2>&1 || true
    fi
    if [ "$unit_installed" -eq 1 ]; then
      systemctl disable "${ENABLED_UNITS[@]}" >/dev/null 2>&1 || true
      local unit
      for unit in "${UNITS[@]}" "$LINK_UNIT"; do
        rm -f "$UNIT_DIR/$unit"
      done
      systemctl daemon-reload >/dev/null 2>&1 || true
      say "the units ${UNITS[*]} were disabled and removed" >&2
    fi
    if [ "$link_installed" -eq 1 ]; then
      rm -f "$LINK"
    fi
    if [ "$opt_installed" -eq 1 ]; then
      rm -rf "$OPT"
      say "$OPT was removed" >&2
    fi
    if [ "$touched" -eq 1 ]; then
      local -a left=()
      [ -e "$ETC" ] && left+=("$ETC")
      [ -e "$LIB" ] && left+=("$LIB")
      getent passwd keel >/dev/null 2>&1 && left+=("the unix user keel")
      [ "$db_created" -eq 1 ] && left+=("the database and role keel")
      if [ "${#left[@]}" -gt 0 ]; then
        say "install.sh: the installation did not complete; left in place: $(IFS=,; printf '%s' "${left[*]}" | sed 's/,/, /g')" >&2
        say "install.sh: run $here/uninstall.sh --purge to clear them before trying again." >&2
      else
        say "install.sh: the installation did not complete; nothing of keel is left on the host" >&2
      fi
      if [ "$products_prepared" -eq 1 ]; then
        say "install.sh: the packages and the host configuration of the products stay installed; uninstall.sh does not remove them and install.sh prepares them again on the next attempt." >&2
      fi
    fi
  fi
  if [ -n "$tmp" ] && [ -d "$tmp" ]; then
    rm -rf "$tmp"
  fi
  exit "$code"
}

need() {
  local tool
  for tool in "$@"; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      fail "$tool is not installed and is needed for this step"
    fi
  done
}

in_container() {
  if command -v systemd-detect-virt >/dev/null 2>&1 && systemd-detect-virt --container --quiet; then
    return 0
  fi
  if [ -f /.dockerenv ]; then
    return 0
  fi
  if grep -qE '(docker|lxc|containerd|kubepods|podman|libpod)' /proc/1/cgroup 2>/dev/null; then
    return 0
  fi
  return 1
}

parse_args() {
  while [ $# -gt 0 ]; do
    case $1 in
      --product) [ $# -ge 2 ] || fail "--product needs a value"; products=$2; shift 2 ;;
      --product=*) products=${1#*=}; shift ;;
      --binary) [ $# -ge 2 ] || fail "--binary needs a value"; binary=$2; shift 2 ;;
      --binary=*) binary=${1#*=}; shift ;;
      --channel) [ $# -ge 2 ] || fail "--channel needs a value"; channel=$2; channel_given=1; shift 2 ;;
      --channel=*) channel=${1#*=}; channel_given=1; shift ;;
      --channel-url) [ $# -ge 2 ] || fail "--channel-url needs a value"; channel_url=$2; shift 2 ;;
      --channel-url=*) channel_url=${1#*=}; shift ;;
      --insecure-rehearsal-channel) insecure_rehearsal_channel=1; shift ;;
      --version) [ $# -ge 2 ] || fail "--version needs a value"; requested_version=$2; shift 2 ;;
      --version=*) requested_version=${1#*=}; shift ;;
      --release-key) [ $# -ge 2 ] || fail "--release-key needs a value"; release_key_file=$2; shift 2 ;;
      --release-key=*) release_key_file=${1#*=}; shift ;;
      --listen) [ $# -ge 2 ] || fail "--listen needs a value"; listen=$2; listen_given=1; shift 2 ;;
      --listen=*) listen=${1#*=}; listen_given=1; shift ;;
      --storage) [ $# -ge 2 ] || fail "--storage needs a value"; vm_storages+=("$2"); shift 2 ;;
      --storage=*) vm_storages+=("${1#*=}"); shift ;;
      --bridge) [ $# -ge 2 ] || fail "--bridge needs a value"; vm_bridges+=("$2"); shift 2 ;;
      --bridge=*) vm_bridges+=("${1#*=}"); shift ;;
      --node) node=1; shift ;;
      --panel) [ $# -ge 2 ] || fail "--panel needs a value"; node_panel=$2; shift 2 ;;
      --panel=*) node_panel=${1#*=}; shift ;;
      --ca) [ $# -ge 2 ] || fail "--ca needs a value"; node_ca=$2; shift 2 ;;
      --ca=*) node_ca=${1#*=}; shift ;;
      --key-file) [ $# -ge 2 ] || fail "--key-file needs a value"; node_key_file=$2; shift 2 ;;
      --key-file=*) node_key_file=${1#*=}; shift ;;
      --yes|-y) yes=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) usage >&2; fail "unknown argument: $1" ;;
    esac
  done
  if [ -z "$products" ] && [ "$node" -eq 0 ]; then
    usage >&2
    fail "--product is required"
  fi
  IFS=, read -r -a product_ids <<<"$products"
  local id
  for id in ${product_ids[@]+"${product_ids[@]}"}; do
    if ! [[ $id =~ ^[a-z][a-z0-9]*$ ]]; then
      fail "the product id \"$id\" is not a lowercase identifier"
    fi
  done
  if ! [[ $listen =~ ^(\[[0-9a-fA-F:.]+\]|[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+):([0-9]{1,5})$ ]]; then
    fail "--listen must be <ipv4>:<port> or [<ipv6>]:<port>, not \"$listen\""
  fi
  local port=${BASH_REMATCH[2]}
  if [ "$port" -lt 1 ] || [ "$port" -gt 65535 ]; then
    fail "--listen names the port $port, which is not between 1 and 65535"
  fi
  case $channel in
    stable|beta) ;;
    *) fail "--channel must be stable or beta, not \"$channel\"" ;;
  esac
  case $channel_url in
    https://*) ;;
    http://*)
      if [ "$insecure_rehearsal_channel" -ne 1 ]; then
        fail "--channel-url $channel_url is plain http; a release channel is read over https. A rehearsal channel on a network you trust is named explicitly with --insecure-rehearsal-channel"
      fi
      if [[ $channel_url =~ $channel_url_unsafe ]]; then
        fail "--channel-url $channel_url carries a character that is not written into $ETC/config.yaml; use letters, digits and . _ ~ : / @ % + = , ; - [ ]"
      fi
      say "warning: the channel $channel_url is reached over plain http; the manifest signature still protects the release"
      ;;
    *) fail "--channel-url must be an https:// address, not \"$channel_url\"" ;;
  esac
  channel_url=${channel_url%/}/
  if [ -n "$requested_version" ] && ! [[ $requested_version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    fail "--version must be a semantic version, not \"$requested_version\""
  fi
  if [ -n "$release_key_file" ]; then
    case $release_key_file in
      /*) ;;
      *) release_key_file=$PWD/$release_key_file ;;
    esac
    [ -f "$release_key_file" ] || fail "--release-key $release_key_file is not a file"
    RELEASE_KEY=$(head -n 1 "$release_key_file")
  fi
  if ! [[ $RELEASE_KEY =~ ^ed25519\ [A-Za-z0-9+/]{43}=( .*)?$ ]]; then
    fail "the release key is not \"ed25519 <base64 of 32 bytes> [comment]\""
  fi
  case $binary in
    '') ;;
    https://*) ;;
    http://*) fail "--binary accepts https URLs only" ;;
    /*) ;;
    *) binary=$PWD/$binary ;;
  esac
  check_vm_args
  check_node_args
}

is_chosen() {
  case " ${product_ids[*]-} " in
    *" $1 "*) return 0 ;;
    *) return 1 ;;
  esac
}

check_vm_args() {
  local value
  if [ "$((${#vm_storages[@]} + ${#vm_bridges[@]}))" -gt 0 ] && ! is_chosen vm; then
    fail "--storage and --bridge belong to the product vm"
  fi
  for value in ${vm_storages[@]+"${vm_storages[@]}"}; do
    if ! [[ $value =~ ^[a-z0-9][a-z0-9-]*=/[A-Za-z0-9._/-]+$ ]]; then
      fail "--storage must be <name>=<directory>, such as local=$VM_VOLUME, with letters, digits and . _ - in the directory, not \"$value\""
    fi
  done
  for value in ${vm_bridges[@]+"${vm_bridges[@]}"}; do
    if ! [[ $value =~ ^[A-Za-z0-9][A-Za-z0-9._-]*(:untagged)?(:[0-9][0-9,-]*)?$ ]] || [[ $value != *:* ]]; then
      fail "--bridge must be <name>:untagged, <name>:<VLANs> or <name>:untagged:<VLANs>, such as br0:untagged:120,200-299, not \"$value\""
    fi
  done
}

listen_host() {
  local value=${listen%:*}
  value=${value#[}
  value=${value%]}
  printf '%s\n' "$value"
}

listen_port() {
  printf '%s\n' "${listen##*:}"
}

probe_host() {
  local host
  host=$(listen_host)
  case $host in
    0.0.0.0) printf '127.0.0.1\n' ;;
    ::) printf '::1\n' ;;
    *) printf '%s\n' "$host" ;;
  esac
}

first_address() {
  hostname -I 2>/dev/null | awk '{ for (i = 1; i <= NF; i++) if ($i ~ /^[0-9.]+$/) { print $i; exit } }'
}

shown_host() {
  local host
  host=$(listen_host)
  case $host in
    0.0.0.0|::)
      local first
      first=$(first_address)
      printf '%s\n' "${first:-127.0.0.1}"
      ;;
    *:*) printf '[%s]\n' "$host" ;;
    *) printf '%s\n' "$host" ;;
  esac
}

listen_unspecified() {
  case $(listen_host) in
    0.0.0.0|::) return 0 ;;
    *) return 1 ;;
  esac
}

listen_loopback() {
  case $(listen_host) in
    127.*|::1) return 0 ;;
    *) return 1 ;;
  esac
}

os_name() {
  local name
  name=$(sed -nE 's/^PRETTY_NAME="?([^"]*)"?$/\1/p' /etc/os-release 2>/dev/null || true)
  printf '%s\n' "${name:-unknown}"
}

check_host() {
  begin "checking the host"
  if [ "$(id -u)" -ne 0 ]; then
    fail "run as root"
  fi
  if in_container; then
    if [ "${KEEL_INSTALL_ALLOW_CONTAINER:-0}" = "1" ]; then
      say "warning: this looks like a container; continuing because KEEL_INSTALL_ALLOW_CONTAINER=1 is set"
    else
      fail "this host is a container; keel is installed on a clean server or virtual machine only"
    fi
  fi
  if [ -e "$OPT" ] || [ -e "$LIB" ]; then
    fail "$OPT or $LIB already exists; this host carries an installation. Use \"keel product enable <id>\" to add a product, or uninstall.sh --purge to start over"
  fi
  if ! command -v apt-get >/dev/null 2>&1; then
    fail "apt-get is not available; the installer supports Debian and Ubuntu only"
  fi
  if [ ! -d /run/systemd/system ] || ! command -v systemctl >/dev/null 2>&1; then
    fail "systemd is not the running init; the installer needs systemd"
  fi
  if [ "$(uname -s)" != "Linux" ]; then
    fail "this is not a Linux host"
  fi
  if [ -z "$binary" ] && [ "$(uname -m)" != "x86_64" ]; then
    fail "the channel publishes $ARCHIVE_TARGET alone; this host is $(uname -m). Pass --binary with a build for it"
  fi
  if ! command -v curl >/dev/null 2>&1; then
    install_curl=1
  fi
  if [ -z "$binary" ] && ! command -v openssl >/dev/null 2>&1; then
    install_openssl=1
  fi
  need tar runuser useradd groupadd getent sha256sum install hostname awk base64 sed
  say "host: $(os_name), $(uname -m), systemd $(systemctl --version | head -n 1 | awk '{print $2}')"
  check_panel_mail
  check_vm_host
}

check_vm_host() {
  is_chosen vm || return 0
  local value
  if [ "$(os_value ID) $(os_value VERSION_ID)" != "debian 13" ]; then
    fail "KeelVM is proven on Debian 13 alone, and this server says it is $(os_value PRETTY_NAME); nothing is installed"
  fi
  if is_of_proxmox; then
    fail "this server runs Proxmox VE, which keeps machines and packages of its own; nothing is installed"
  fi
  if [ "$(uname -m)" != "x86_64" ]; then
    fail "KeelVM runs machines on x86_64 alone, and this server is $(uname -m); nothing is installed"
  fi
  if [ ! -c "$VM_KVM" ]; then
    fail "$VM_KVM is not there, so this server runs no machines; nothing is installed. Turn the virtualization of the processor (VT-x or AMD-V) on in the BIOS; on a virtual server ask its provider for nested virtualization"
  fi
  for value in ${vm_storages[@]+"${vm_storages[@]}"}; do
    check_vm_storage "$value" "${value#*=}"
  done
  for value in ${vm_bridges[@]+"${vm_bridges[@]}"}; do
    check_vm_bridge "$value" "${value%%:*}"
  done
}

is_of_proxmox() {
  local package
  [ ! -e "$VM_OF_PROXMOX" ] || return 0
  need dpkg-query
  for package in "${VM_PROXMOX_PACKAGES[@]}"; do
    if package_installed "$package"; then
      return 0
    fi
  done
  return 1
}

check_vm_storage() {
  local value=$1 path=$2 found
  if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
    fail "--storage $value: $path is a link or a file, and a storage is a directory; nothing is installed. Name another directory"
  fi
  if [ ! -e "$path" ]; then
    fail "--storage $value: the directory $path is not there; nothing is installed. $(vm_volume_lines "$path")"
  fi
  found=$(stat -f -c %T -- "$path") || fail "--storage $value: the file system of $path is not known; nothing is installed"
  if [ "$found" != "xfs" ] || [ "$(stat -c %d -- "$path")" = "$(stat -c %d -- /)" ]; then
    fail "--storage $value: $path is on the volume of the system or on $found, and the disks of machines need an XFS volume of their own; nothing is installed. $(vm_volume_advice "$path")"
  fi
}

vm_volume_advice() {
  local entries
  if ! entries=$(ls -A -- "$1"); then
    printf '%s\n' "What $1 holds is not known, and a volume mounted there would hide it: name another directory"
  elif [ -n "$entries" ]; then
    printf '%s\n' "$1 holds files, and a volume mounted there would hide them: name a directory that is empty or not there yet, and the installer prints the commands that make its volume"
  else
    vm_volume_lines "$1"
  fi
}

vm_label_taken() {
  [ -e "$VM_LABELS/$1" ] || [ -L "$VM_LABELS/$1" ] || grep -qsE "^[[:space:]]*LABEL=\"?$1\"?[[:space:]]" "$VM_FSTAB"
}

vm_volume_lines() {
  local label=keel-vm next=2
  while vm_label_taken "$label"; do
    label=keel-vm-$next
    next=$((next + 1))
  done
  printf '%s\n' "These commands make the volume, with an empty disk of this server in the place of DISK:"
  printf '  %s\n' "apt-get update && apt-get install xfsprogs" \
    "mkfs.xfs -L $label /dev/DISK && mkdir -p $1 && echo \"LABEL=$label $1 xfs defaults,nofail 0 0\" >> /etc/fstab && mount $1"
}

check_vm_bridge() {
  local value=$1 name=$2 filters
  if [ ! -d "$VM_INTERFACES/$name/bridge" ]; then
    fail "--bridge $value: there is no bridge $name on this server; nothing is installed. Make it first, or leave --bridge out: the installer then prints the lines that make one for this server"
  fi
  if [[ $value =~ :[0-9] ]]; then
    filters=$(cat "$VM_INTERFACES/$name/bridge/vlan_filtering") || fail "--bridge $value: whether $name filters VLANs is not known; nothing is installed"
    if [ "$filters" != "1" ]; then
      fail "--bridge $value: $name does not filter VLANs; nothing is installed. Turn it on in the settings of the network, and for now with: ip link set dev $name type bridge vlan_filtering 1"
    fi
  fi
}

package_installed() {
  local status code=0
  status=$(dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null) || code=$?
  case $code in
    0) [ "$status" = "installed" ] ;;
    1) return 1 ;;
    *) fail "dpkg-query failed with exit $code, so whether $1 is installed is unknown; nothing is installed" ;;
  esac
}

find_unread_postfix_conflicts() {
  local name=$1 stock=$2 ours=$3 line value
  local pattern="^${name}[[:space:]]*=[[:space:]]*(.*)\$"
  while IFS= read -r line || [ -n "$line" ]; do
    [[ $line =~ $pattern ]] || continue
    value=${BASH_REMATCH[1]}
    value=${value%"${value##*[![:space:]]}"}
    if [ -z "$value" ] || { [ "$value" != "$stock" ] && [ "$value" != "$ours" ]; }; then
      mail_conflicts+=("$PANEL_POSTFIX_MAIN: $name is set to \"$value\"")
    fi
  done <"$PANEL_POSTFIX_MAIN"
}

find_postfix_conflicts() {
  [ -e "$PANEL_POSTFIX_MAIN" ] || return 0
  local -a own=()
  local setting default name stock ours value
  while IFS= read -r setting; do
    own+=("$setting")
  done < <(panel_postfix_settings)
  for default in "${PANEL_POSTFIX_STOCK[@]}"; do
    name=${default%% = *}
    stock=${default#* = }
    ours=$stock
    for setting in "${own[@]}"; do
      if [ "${setting%% = *}" = "$name" ]; then
        ours=${setting#* = }
      fi
    done
    if ! command -v postconf >/dev/null 2>&1; then
      find_unread_postfix_conflicts "$name" "$stock" "$ours"
    elif ! value=$(LC_ALL=C postconf -h "$name"); then
      mail_conflicts+=("$PANEL_POSTFIX_MAIN: postconf cannot read $name")
    elif [ "$value" != "$stock" ] && [ "$value" != "$ours" ]; then
      mail_conflicts+=("$PANEL_POSTFIX_MAIN: $name is set to \"$value\"")
    fi
  done
}

find_dovecot_conflicts() {
  local file state
  for file in "$PANEL_DOVECOT_DIR"/dovecot.conf "$PANEL_DOVECOT_DIR"/local.conf "$PANEL_DOVECOT_DIR"/conf.d/*.conf "$PANEL_DOVECOT_DIR"/conf.d/*.conf.ext; do
    [ -e "$file" ] || continue
    if ! command -v ucfq >/dev/null 2>&1; then
      mail_conflicts+=("$PANEL_DOVECOT_DIR: ucfq is not installed, so whether the files are the ones of the distribution is unknown")
      return 0
    fi
    state=$(LC_ALL=C ucfq -w "$file") || state=""
    if [ "${state##*:}" != "No" ]; then
      mail_conflicts+=("$file: not the file the distribution installed")
    fi
  done
}

holds_mail() {
  local entries
  if [ -d "$1" ]; then
    entries=$(ls -A -- "$1") || fail "$1 cannot be listed, so whether it holds mail is unknown; nothing is installed"
    [ -n "$entries" ]
  else
    [ -s "$1" ]
  fi
}

find_mailbox_conflicts() {
  local accounts name uid home
  accounts=$(getent passwd) || fail "getent passwd failed, so whether the accounts of this host have mail is unknown; nothing is installed"
  while IFS=: read -r name _ uid _ _ home _; do
    if [ "$uid" -lt 1000 ] || [ "$uid" -eq 65534 ]; then
      continue
    fi
    if holds_mail "$PANEL_MAIL_SPOOL/$name"; then
      mail_conflicts+=("$PANEL_MAIL_SPOOL/$name: the account $name has mail there")
    fi
    if [ -n "$home" ] && [ -d "$home/mail" ]; then
      mail_conflicts+=("$home/mail: the account $name has mail folders there")
    fi
  done <<<"$accounts"
}

check_panel_mail() {
  case " ${product_ids[*]} " in
    *" panel "*) ;;
    *) return 0 ;;
  esac
  need dpkg-query
  mail_conflicts=()
  find_postfix_conflicts
  if [ ! -e "$PANEL_MAIL_DROP_IN" ] && package_installed dovecot-core; then
    find_dovecot_conflicts
    find_mailbox_conflicts
  fi
  if [ "${#mail_conflicts[@]}" -gt 0 ]; then
    fail "this host already has mail of its own, and KeelPanel would replace its settings and hide its messages from IMAP:$(printf '\n  %s' "${mail_conflicts[@]}")
Nothing is installed or changed. Install KeelPanel on a clean server; KeelDNS alone installs on this host too: --product dns"
  fi
  local package
  for package in exim4-daemon-light exim4-daemon-heavy; do
    if package_installed "$package"; then
      say "warning: $package is installed; postfix, which panel needs, replaces it"
    fi
  done
}

confirm() {
  say ""
  say "This will install keel on $(hostname):"
  say "  products:   $products"
  if [ -n "$binary" ]; then
    say "  binary:     $binary (an override; the manifest signature is not checked)"
  else
    say "  channel:    $channel at $channel_url${requested_version:+, version $requested_version}"
    say "  key:        ${RELEASE_KEY#ed25519 }"
  fi
  say "  listen:     $listen"
  say "  paths:      $OPT $ETC $LIB $RUN"
  say "  postgres:   from the distribution unless a server answers on $PG_SOCKET_DIR"
  if is_chosen vm; then
    say "  machines:   libvirt and QEMU from trixie-backports"
    say "  storages:   ${vm_storages[*]:-the XFS volumes mounted under ${VM_VOLUME%/*}}"
    say "  bridges:    ${vm_bridges[*]:-the only bridge with a network card}"
  fi
  say ""
  if [ "$yes" -eq 1 ]; then
    return
  fi
  if [ ! -t 0 ]; then
    fail "stdin is not a terminal; pass --yes to confirm"
  fi
  local answer
  read -r -p 'Type "yes" to continue: ' answer
  if [ "$answer" != "yes" ]; then
    fail "cancelled"
  fi
}

check_panel_packages() {
  case " ${product_ids[*]} " in
    *" panel "*) ;;
    *) return 0 ;;
  esac
  begin "checking that the package sources offer dovecot 2.4 for panel"
  need apt-cache dpkg
  DEBIAN_FRONTEND=noninteractive apt-get update -q || fail "apt-get update failed, so the version of dovecot on offer is unknown; nothing is installed. Either the package sources cannot be reached or another program holds apt; run the installer again later"
  local candidate
  candidate=$(LC_ALL=C apt-cache policy dovecot-core | sed -nE 's/^[[:space:]]*Candidate:[[:space:]]*//p') || fail "apt-cache policy dovecot-core failed; nothing is installed"
  if [ -z "$candidate" ] || [ "$candidate" = "(none)" ]; then
    fail "the package dovecot-core is not in the package sources of this host and KeelPanel needs it; nothing is installed. apt-get update may have failed to fetch the lists; see its output above"
  fi
  if ! dpkg --compare-versions "${candidate#*:}" ge 2.4; then
    fail "$(os_name) offers dovecot-core $candidate, and KeelPanel needs dovecot 2.4, that is Debian 13 or newer; nothing is installed. KeelDNS alone installs on this system too: --product dns"
  fi
  say "dovecot-core $candidate"
}

pg_socket_port() {
  local socket
  for socket in "$PG_SOCKET_DIR"/.s.PGSQL.*; do
    if [ -S "$socket" ]; then
      printf '%s\n' "${socket##*.}"
      return 0
    fi
  done
  return 1
}

pg_clusters_exist() {
  command -v pg_lsclusters >/dev/null 2>&1 && [ "$(pg_lsclusters --no-header 2>/dev/null | wc -l)" -gt 0 ]
}

apt_install() {
  begin "installing packages: $*"
  touched=1
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -q
  apt-get install -y -q --no-install-recommends "$@"
}

ensure_tools() {
  local -a packages=()
  if [ "$install_curl" -eq 1 ]; then
    packages+=(curl ca-certificates)
  fi
  if [ "$install_openssl" -eq 1 ]; then
    packages+=(openssl)
  fi
  if [ "${#packages[@]}" -gt 0 ]; then
    apt_install "${packages[@]}"
  fi
  need curl
  if [ -z "$binary" ]; then
    need openssl
    case $(openssl version 2>/dev/null) in
      OpenSSL\ 1.1.*|OpenSSL\ 3*|OpenSSL\ [4-9]*) ;;
      *) fail "openssl is $(openssl version 2>/dev/null); the signature check needs OpenSSL 1.1.1 or newer" ;;
    esac
  fi
}

download() {
  local url=$1 out=$2
  local -a options=(-fsSL --connect-timeout 15 --retry 3 --retry-delay 2 --retry-connrefused)
  case $url in
    https://*) curl "${options[@]}" --proto '=https' --proto-redir '=https' -o "$out" "$url" ;;
    *) curl "${options[@]}" -o "$out" "$url" ;;
  esac
}

json_string() {
  local file=$1 field=$2
  sed -nE "s/^[[:space:]]*\"$field\"[[:space:]]*:[[:space:]]*\"([^\"]*)\".*$/\1/p" "$file" | head -n 1
}

json_number() {
  local file=$1 field=$2
  sed -nE "s/^[[:space:]]*\"$field\"[[:space:]]*:[[:space:]]*([0-9]+)[[:space:]]*,?[[:space:]]*$/\1/p" "$file" | head -n 1
}

utc_text() {
  date -u -d "@$1" '+%Y-%m-%d %H:%M:%S UTC' 2>/dev/null || printf '%s seconds since the Unix epoch\n' "$1"
}

check_head_fresh() {
  local payload=$1 now=$2 channel_name=$3
  local expires_at
  if ! [[ $now =~ ^[0-9]{1,18}$ ]]; then
    fail "the clock of this host gave \"$now\" instead of the time in seconds, so the head of the $channel_name channel cannot be checked for expiry and is refused"
  fi
  expires_at=$(json_number "$payload" expires_at)
  if ! [[ $expires_at =~ ^[0-9]{1,18}$ ]]; then
    fail "the head of the $channel_name channel carries no usable expires_at; a head without an expiry is refused. Try again later, when the channel has been published again, or use another channel with --channel or --channel-url"
  fi
  if ! [ "$expires_at" -gt "$now" ]; then
    fail "the head of the $channel_name channel expired at $(utc_text "$expires_at"); an expired head is refused. Try again later, when the channel has been refreshed, or use another channel with --channel or --channel-url"
  fi
}

verify_signed() {
  local file=$1 key=$2 out=$3
  local work
  work=$(mktemp -d "${tmp:-/tmp}/verify.XXXXXX")
  if [ "$(wc -c <"$file")" -gt "$MANIFEST_MAX_BYTES" ]; then
    rm -rf "$work"
    say "the manifest is larger than $MANIFEST_MAX_BYTES bytes" >&2
    return 1
  fi
  local payload signature
  payload=$(json_string "$file" payload)
  signature=$(json_string "$file" signature)
  if [ -z "$payload" ] || [ -z "$signature" ]; then
    rm -rf "$work"
    say "the manifest is not a signed envelope with payload and signature" >&2
    return 1
  fi
  if ! { printf '%b' "$ED25519_SPKI_PREFIX"; printf '%s' "${key#ed25519 }" | awk '{print $1}' | base64 -d; } >"$work/key.der" 2>/dev/null \
    || ! openssl pkey -pubin -inform DER -in "$work/key.der" -out "$work/key.pem" >/dev/null 2>&1; then
    rm -rf "$work"
    say "the release key does not decode" >&2
    return 1
  fi
  if ! printf '%s' "$payload" | base64 -d >"$work/payload" 2>/dev/null \
    || ! printf '%s' "$signature" | base64 -d >"$work/signature" 2>/dev/null; then
    rm -rf "$work"
    say "the payload or the signature is not base64" >&2
    return 1
  fi
  if ! openssl pkeyutl -verify -pubin -inkey "$work/key.pem" -rawin -in "$work/payload" -sigfile "$work/signature" >/dev/null 2>&1; then
    rm -rf "$work"
    say "the signature does not verify with the release key" >&2
    return 1
  fi
  cp "$work/payload" "$out"
  rm -rf "$work"
}

fetch_release() {
  tmp=$(mktemp -d /tmp/keel-install.XXXXXX)
  if [ -n "$binary" ]; then
    fetch_binary
  else
    fetch_from_channel
  fi
}

fetch_from_channel() {
  local manifest_url
  if [ -n "$requested_version" ]; then
    manifest_url="${channel_url}versions/$requested_version/manifest.json"
  else
    manifest_url="${channel_url}$channel/manifest.json"
  fi
  begin "fetching the release manifest $manifest_url"
  download "$manifest_url" "$tmp/manifest.json"
  begin "verifying the Ed25519 signature of the release manifest"
  if ! verify_signed "$tmp/manifest.json" "$RELEASE_KEY" "$tmp/payload.json"; then
    fail "the release manifest at $manifest_url is not signed by the release key; nothing was unpacked"
  fi
  if [ -z "$requested_version" ]; then
    check_head_fresh "$tmp/payload.json" "$(date +%s)" "$channel"
  fi
  version=$(json_string "$tmp/payload.json" version)
  local sha256
  sha256=$(json_string "$tmp/payload.json" sha256)
  if [ -z "$version" ] || ! [[ $sha256 =~ ^[0-9a-f]{64}$ ]]; then
    fail "the verified manifest names no version or no sha256"
  fi
  if [ -n "$requested_version" ] && [ "$version" != "$requested_version" ]; then
    fail "the manifest of $requested_version names the version $version"
  fi
  say "the manifest is signed by the release key: keel $version, sha256 $sha256"
  local name="keel-$version-$ARCHIVE_TARGET.tar.zst"
  local archive_url="${channel_url}versions/$version/$name"
  begin "downloading $archive_url"
  download "$archive_url" "$tmp/$name"
  begin "verifying the sha256 of $name against the manifest"
  (cd "$tmp" && printf '%s  %s\n' "$sha256" "$name" | sha256sum -c --strict --quiet)
  unpack "$tmp/$name" "$name"
  install -m 0644 -o root -g root "$tmp/manifest.json" "$OPT/staging/manifest.json"
}

fetch_binary() {
  begin "fetching the binary"
  local source name
  case $binary in
    https://*)
      name=${binary##*/}
      say "downloading $binary"
      download "$binary" "$tmp/$name"
      if download "$binary.sha256" "$tmp/$name.sha256" 2>/dev/null; then
        say "downloaded $binary.sha256"
      else
        rm -f "$tmp/$name.sha256"
      fi
      source=$tmp/$name
      ;;
    *)
      if [ ! -f "$binary" ]; then
        fail "$binary is not a file"
      fi
      name=${binary##*/}
      source=$binary
      ;;
  esac
  if [ -f "$source.sha256" ]; then
    begin "verifying the checksum of $name"
    (cd "$(dirname "$source")" && sha256sum -c --strict "$name.sha256")
  else
    say "no $name.sha256 next to $binary; the checksum is not verified"
  fi
  unpack "$source" "$name"
}

unpack() {
  local source=$1 name=$2
  begin "unpacking the release under $OPT/staging"
  touched=1
  install -d -m 0755 -o root -g root "$OPT" "$OPT/staging"
  opt_installed=1
  local magic
  magic=$(head -c 4 "$source" | od -An -c | tr -d ' \n')
  if [ "$magic" = "177ELF" ]; then
    install -m 0755 -o root -g root "$source" "$staged"
  else
    if ! command -v zstd >/dev/null 2>&1; then
      apt_install zstd
      begin "unpacking the release under $OPT/staging"
    fi
    if ! zstd -d -c "$source" | tar -x -C "$OPT/staging" 2>/dev/null; then
      fail "$name is neither an ELF binary nor a tar.zst archive"
    fi
    if [ ! -f "$staged" ]; then
      fail "$name does not carry keel at the root of the archive"
    fi
    chown -R root:root "$OPT/staging"
    chmod -R u=rwX,go=rX "$OPT/staging"
    chmod 0755 "$staged"
  fi
  local reported
  if ! reported=$("$staged" --version 2>&1); then
    fail "the binary does not run on this host ($(uname -m)): $reported"
  fi
  reported=${reported#keel }
  if [ -z "$reported" ]; then
    fail "the binary did not print its version"
  fi
  if [ -n "$version" ] && [ "$reported" != "$version" ]; then
    fail "the manifest names keel $version but the binary prints $reported"
  fi
  version=$reported
  say "keel $version"
}

vm_setup_args() {
  local value
  vm_args=(vm setup)
  for value in ${vm_storages[@]+"${vm_storages[@]}"}; do
    vm_args+=("--storage=$value")
  done
  for value in ${vm_bridges[@]+"${vm_bridges[@]}"}; do
    vm_args+=("--bridge=$value")
  done
}

check_vm_release() {
  is_chosen vm || return 0
  begin "checking that keel $version carries vm"
  if ! "$staged" vm setup --help </dev/null >/dev/null 2>&1; then
    fail "keel $version does not carry the product vm; choose a release that does"
  fi
  local told
  vm_setup_args
  if ! told=$("$staged" "${vm_args[@]}" --help </dev/null 2>&1); then
    fail "keel $version does not take what was asked for: $told"
  fi
}

ensure_postgres() {
  begin "checking for a Postgres server on $PG_SOCKET_DIR"
  local port
  if port=$(pg_socket_port); then
    say "a server answers on $PG_SOCKET_DIR/.s.PGSQL.$port"
  elif pg_clusters_exist; then
    pg_lsclusters >&2 || true
    fail "a Postgres cluster exists on this host but no server answers on $PG_SOCKET_DIR; start it (systemctl start postgresql) and run the installer again"
  else
    apt_install postgresql
    begin "starting the Postgres server"
    systemctl enable --now postgresql.service
    begin "waiting for the Postgres server"
    local waited=0
    until port=$(pg_socket_port); do
      if [ "$waited" -ge 60 ]; then
        fail "no server answered on $PG_SOCKET_DIR within 60 s after installing postgresql"
      fi
      sleep 1
      waited=$((waited + 1))
    done
    say "postgresql is installed and answers on $PG_SOCKET_DIR/.s.PGSQL.$port"
  fi
  pg_port=$port
  need psql
  begin "checking the Postgres version"
  local number
  number=$(pg_sql "SHOW server_version_num")
  if [ "$number" -lt "$PG_MIN_VERSION" ]; then
    fail "the Postgres server is version $number; keel needs 15 or newer"
  fi
  say "server version $(pg_sql "SHOW server_version")"
}

pg_sql() {
  (cd / && runuser -u postgres -- env -i PATH=/usr/bin:/bin HOME=/var/lib/postgresql psql -X -U postgres -h "$PG_SOCKET_DIR" -p "$pg_port" -d postgres -qAt -v ON_ERROR_STOP=1 -c "$1")
}

ensure_role_and_database() {
  begin "creating the Postgres role keel and the database keel"
  if [ "$(pg_sql "SELECT 1 FROM pg_roles WHERE rolname = 'keel'")" = "1" ]; then
    say "the role keel exists"
  else
    touched=1
    db_created=1
    pg_sql "CREATE ROLE keel LOGIN" >/dev/null
    say "created the role keel"
  fi
  if [ "$(pg_sql "SELECT 1 FROM pg_database WHERE datname = 'keel'")" = "1" ]; then
    say "the database keel exists"
  else
    touched=1
    db_created=1
    pg_sql "CREATE DATABASE keel OWNER keel" >/dev/null
    say "created the database keel owned by keel"
  fi
}

ensure_user() {
  begin "creating the unix user and group keel"
  if getent group keel >/dev/null; then
    say "the group keel exists"
  else
    touched=1
    groupadd --system keel
    say "created the group keel"
  fi
  if getent passwd keel >/dev/null; then
    say "the user keel exists"
  else
    touched=1
    useradd --system --gid keel --home-dir "$LIB" --no-create-home --shell /usr/sbin/nologin --comment "keel" keel
    say "created the user keel"
  fi
}

uid_range_free() {
  local from=$1 to=$2 file
  if getent passwd | awk -F: -v from="$from" -v to="$to" '$3 >= from && $3 <= to { found = 1 } END { exit !found }'; then
    return 1
  fi
  for file in "${SUBID_FILES[@]}"; do
    [ -f "$file" ] || continue
    if awk -F: -v from="$from" -v to="$to" '$2 != "" && $3 != "" { start = $2 + 0; end = $2 + $3 - 1; if (start <= to && end >= from) found = 1 } END { exit !found }' "$file"; then
      return 1
    fi
  done
  return 0
}

allot_uid_range() {
  begin "allotting the uid range the host agent may manage"
  local from=$UID_RANGE_START to
  while :; do
    to=$((from + UID_RANGE_SIZE - 1))
    if [ "$to" -gt "$UID_RANGE_CEILING" ]; then
      fail "no free range of $UID_RANGE_SIZE uids between $UID_RANGE_START and $UID_RANGE_CEILING"
    fi
    if uid_range_free "$from" "$to"; then
      break
    fi
    say "the range $from-$to is taken by an account or a subordinate range; trying the next"
    from=$((from + UID_RANGE_SIZE))
  done
  uid_from=$from
  uid_to=$to
  say "the installation manages uids $uid_from to $uid_to"
}

check_peer_auth() {
  begin "checking peer authentication as keel"
  local answer
  if ! answer=$(cd / && runuser -u keel -- env -i PATH=/usr/bin:/bin HOME="$LIB" psql -X -U keel -h "$PG_SOCKET_DIR" -p "$pg_port" -d keel -qAt -c "SELECT current_user" 2>&1); then
    say "$answer" >&2
    fail "the unix user keel cannot connect to the database keel over $PG_SOCKET_DIR; pg_hba.conf must allow peer authentication for local connections"
  fi
  say "connected as $answer"
}

release_file() {
  local name=$1 fallback=$2
  if [ -f "$OPT/versions/$version/$name" ]; then
    say "$name comes with the release"
    return 0
  fi
  if [ ! -f "$fallback" ]; then
    return 1
  fi
  install -D -m 0644 -o root -g root "$fallback" "$OPT/versions/$version/$name"
  say "the release does not carry $name; taken from $fallback"
}

render_config() {
  if [ "$listen" != "$KERNEL_LISTEN" ]; then
    printf 'listen: "%s"\n' "$listen"
  fi
  if [ "$pg_port" != "5432" ]; then
    printf 'database: "postgres:///keel?host=%s&port=%s"\n' "$PG_SOCKET_DIR" "$pg_port"
  fi
  if [ "$insecure_rehearsal_channel" -eq 1 ]; then
    case $channel_url in
      http://*) printf 'update:\n  channel_url: "%s"\n  insecure_rehearsal_channel: true\n' "$channel_url" ;;
    esac
  fi
}

install_files() {
  begin "installing the release under $OPT/versions/$version"
  install -d -m 0755 -o root -g root "$OPT/versions" "$OPT/bin"
  mv "$OPT/staging" "$OPT/versions/$version"
  ln -sfn "$OPT/versions/$version/keel" "$OPT/bin/current"
  release_file config-sample.yaml "$here/config-sample.yaml" || say "no config-sample.yaml in the release or next to install.sh; none installed"
  if [ -L "$LINK" ] || [ ! -e "$LINK" ]; then
    ln -sfn "$OPT/bin/current" "$LINK"
    link_installed=1
  else
    say "$LINK exists and is not a symlink; left alone"
  fi
  begin "creating $ETC and $LIB"
  install -d -m 0750 -o root -g keel "$ETC" "$ETC/templates"
  install -d -m 0700 -o keel -g keel "$LIB" "$LIB/tls" "$LIB/backups" "$LIB/plugins" "$LIB/tasks"
  begin "writing $ETC/config.yaml"
  render_config >"$ETC/config.yaml"
  chown root:keel "$ETC/config.yaml"
  chmod 0640 "$ETC/config.yaml"
  if [ -s "$ETC/config.yaml" ]; then
    sed 's/^/  /' "$ETC/config.yaml"
  else
    say "  (empty: every key keeps the kernel's default)"
  fi
}

install_policy() {
  begin "writing the host agent policy $AGENT_POLICY with uid_range $uid_from to $uid_to"
  if [ -f "$AGENT_POLICY" ]; then
    say "$AGENT_POLICY exists from an earlier installation; kept as it is, the allotted uid range is not written"
    return
  fi
  if ! release_file deploy/agent.yaml "$here/agent.yaml"; then
    fail "the release does not carry deploy/agent.yaml and $here/agent.yaml is missing; copy the whole deploy/ directory next to install.sh"
  fi
  local template="$OPT/versions/$version/deploy/agent.yaml"
  if [ "$(grep -cE '^  uid_range:' "$template")" != "1" ]; then
    fail "$template does not carry exactly one uid_range line under policy"
  fi
  sed -E "s/^  uid_range:.*$/  uid_range: { from: $uid_from, to: $uid_to }/" "$template" >"$tmp/agent.yaml"
  install -m 0640 -o root -g keel "$tmp/agent.yaml" "$AGENT_POLICY"
  policy_written=1
  sed 's/^/  /' "$AGENT_POLICY"
}

install_units() {
  begin "installing the units ${UNITS[*]} from $OPT/versions/$version/deploy/systemd"
  local unit
  for unit in "${UNITS[@]}"; do
    if ! release_file "deploy/systemd/$unit" "$here/systemd/$unit"; then
      fail "the release does not carry deploy/systemd/$unit and $here/systemd/$unit is missing; copy the whole deploy/ directory next to install.sh"
    fi
    install -m 0644 -o root -g root "$OPT/versions/$version/deploy/systemd/$unit" "$UNIT_DIR/$unit"
  done
  if [ -f "$OPT/versions/$version/deploy/systemd/$LINK_UNIT" ]; then
    install -m 0644 -o root -g root "$OPT/versions/$version/deploy/systemd/$LINK_UNIT" "$UNIT_DIR/$LINK_UNIT"
    say "$LINK_UNIT stays off until this server is enrolled as a node"
  else
    say "the release carries no $LINK_UNIT, so this version cannot be a node of a cluster"
  fi
  unit_installed=1
  systemctl daemon-reload
  systemctl enable "${ENABLED_UNITS[@]}"
}

product_packages() {
  case $1 in
    panel) printf '%s\n' "${PANEL_PACKAGES[@]}" ;;
    dns) printf '%s\n' "${DNS_PACKAGES[@]}" ;;
  esac
}

prepare_products() {
  local id
  for id in "${product_ids[@]}"; do
    case $id in
      panel) prepare_panel ;;
      dns) prepare_dns ;;
    esac
  done
  if is_chosen vm; then
    prepare_vm
  fi
}

prepare_vm() {
  begin "preparing this server for the machines of vm"
  products_prepared=1
  vm_setup_args
  if "$OPT/bin/current" "${vm_args[@]}" </dev/null 2>&1 | tee "$tmp/vm-setup"; then
    vm_missing=$(sed -n "s/^$VM_UNREADY//p" "$tmp/vm-setup")
    return
  fi
  vm_fault=$(sed -n -e '/^error: /,$ { s/^error: //; p; d; }' -e 's/^missing: //p' "$tmp/vm-setup")
  vm_fault=${vm_fault:-"it ended without a reason; its lines are in the output above"}
  say "warning: keel vm setup stopped, so this server is not ready for machines; the installation goes on without them, and its report ends with what to do" >&2
}

report_vm_fault() {
  local command=keel
  [ -n "$vm_fault" ] || return 0
  if [ "$link_installed" -ne 1 ]; then
    command=$OPT/bin/current
  fi
  say ""
  say "This server is not ready for machines. The panel is installed and works without them; keel vm setup stopped:"
  printf '%s\n' "$vm_fault" | sed 's/^/  /'
  say "Put that right and run this as root, with another --storage or --bridge when the reason is in one of them:"
  say "  $command ${vm_args[*]}"
}

prepare_dns() {
  products_prepared=1
  apt_install "${DNS_PACKAGES[@]}"
  begin "preparing bind for dns"
  [ -d "$DNS_ZONES" ] || install -d -m 0755 -o root -g bind "$DNS_ZONES"
  [ -d "$DNS_INCLUDE_DIR" ] || install -d -m 0755 -o root -g bind "$DNS_INCLUDE_DIR"
  if [ ! -e "$DNS_INDEX" ]; then
    install -m 0644 -o root -g root /dev/null "$DNS_INDEX"
  fi
  local out saved="" created=0 added=0
  if ! grep -qxF "$DNS_INCLUDE_LINE" "$DNS_NAMED_LOCAL" 2>/dev/null; then
    if [ -e "$DNS_NAMED_LOCAL" ]; then
      saved=$(mktemp)
      cp -p "$DNS_NAMED_LOCAL" "$saved"
      if [ -s "$DNS_NAMED_LOCAL" ] && [ -n "$(tail -c1 "$DNS_NAMED_LOCAL")" ]; then
        printf '\n' >>"$DNS_NAMED_LOCAL"
      fi
    else
      created=1
    fi
    printf '%s\n' "$DNS_INCLUDE_LINE" >>"$DNS_NAMED_LOCAL"
    if [ "$created" -eq 1 ]; then
      chmod 0644 "$DNS_NAMED_LOCAL"
      chgrp bind "$DNS_NAMED_LOCAL"
    fi
    added=1
  fi
  if ! out=$(named-checkconf -z 2>&1); then
    if [ "$added" -eq 1 ]; then
      if [ "$created" -eq 1 ]; then
        rm -f "$DNS_NAMED_LOCAL"
      else
        cat "$saved" >"$DNS_NAMED_LOCAL"
      fi
    fi
    if [ -n "$saved" ]; then
      rm -f "$saved"
    fi
    fail "named-checkconf -z refuses the configuration with $DNS_INDEX included: $out"
  fi
  if [ -n "$saved" ]; then
    rm -f "$saved"
  fi
  systemctl enable --now "$DNS_NAMED_UNIT" || fail "$DNS_NAMED_UNIT did not start; see journalctl -u named, and another service may hold port 53: ss -lnup 'sport = :53'"
  systemctl reload "$DNS_NAMED_UNIT" || fail "$DNS_NAMED_UNIT did not reload; see journalctl -u named"
}

prepare_panel() {
  local -a packages=()
  local package
  while IFS= read -r package; do
    packages+=("$package")
  done < <(product_packages panel)
  need debconf-set-selections
  printf '%s\n' "postfix postfix/main_mailer_type select Internet Site" "postfix postfix/mailname string $(hostname -f 2>/dev/null || hostname)" | debconf-set-selections
  products_prepared=1
  apt_install "${packages[@]}"
  begin "preparing the roots of panel"
  install -d -m 0755 -o root -g root "$PANEL_WWW" "$PANEL_CHALLENGES"
  install -d -m 0711 -o root -g root "$PANEL_DUMPS" "$PANEL_BACKUPS"
  install -d -m 0700 -o root -g root "$PANEL_CERTS"
  install -d -m 0700 -o keel -g keel "$PANEL_TRANSFER"
  prepare_panel_unit
  prepare_panel_mail
  prepare_panel_ftp
  start_panel_units
  prepare_panel_signer
}

prepare_panel_unit() {
  begin "letting keel.service write the transfer root of panel"
  install -d -m 0755 -o root -g root "$PANEL_UNIT_DROP_IN_DIR"
  install -m 0644 -o root -g root /dev/null "$PANEL_UNIT_DROP_IN"
  printf '%s\n' "[Service]" "ReadWritePaths=$PANEL_TRANSFER" >"$PANEL_UNIT_DROP_IN"
}

panel_postfix_settings() {
  printf '%s\n' \
    "virtual_mailbox_domains = hash:$PANEL_MAIL_MAPS/keel-panel-domains" \
    "virtual_mailbox_maps = hash:$PANEL_MAIL_MAPS/keel-panel-mailboxes" \
    "virtual_alias_maps = hash:$PANEL_MAIL_MAPS/keel-panel-aliases" \
    "virtual_transport = lmtp:unix:private/dovecot-lmtp"
}

prepare_panel_mail() {
  begin "pointing postfix and dovecot at the mailboxes of panel"
  need postconf postmap doveconf postfix
  if ! getent passwd "$PANEL_MAIL_USER" >/dev/null; then
    useradd --system --home-dir "$PANEL_MAILDIRS" --no-create-home --shell "$NOLOGIN" "$PANEL_MAIL_USER"
  fi
  install -d -m 0755 -o root -g root "$PANEL_MAIL_MAPS"
  install -d -m 0750 -o root -g dovecot "$PANEL_MAIL_PASSWD_DIR"
  install -d -m 0700 -o "$PANEL_MAIL_USER" -g "$PANEL_MAIL_USER" "$PANEL_MAILDIRS"
  local map setting
  local -a settings=()
  for map in "${PANEL_MAIL_MAP_NAMES[@]}"; do
    [ -f "$PANEL_MAIL_MAPS/keel-panel-$map" ] || install -m 0644 -o root -g root /dev/null "$PANEL_MAIL_MAPS/keel-panel-$map"
    postmap "hash:$PANEL_MAIL_MAPS/keel-panel-$map"
  done
  [ -f "$PANEL_MAIL_PASSWD" ] || install -m 0640 -o dovecot -g dovecot /dev/null "$PANEL_MAIL_PASSWD"
  while IFS= read -r setting; do
    settings+=("$setting")
  done < <(panel_postfix_settings)
  postconf -e "${settings[@]}"
  cat >"$PANEL_MAIL_DROP_IN" <<CONF
mail_driver = maildir
mail_path = ~/Maildir
mail_inbox_path = ~/Maildir
mail_uid = $PANEL_MAIL_USER
mail_gid = $PANEL_MAIL_USER
passdb pam {
  skip = unauthenticated
}
passdb passwd-file {
  passwd_file_path = $PANEL_MAIL_PASSWD
}
userdb passwd-file {
  passwd_file_path = $PANEL_MAIL_PASSWD
}
mail_plugins {
  quota = yes
  fts = yes
  fts_flatcurve = yes
}
fts_autoindex = no
fts_search_add_missing = body-search-only
fts_search_read_fallback = no
fts_search_timeout = 12s
language_filters = lowercase normalizer-icu
language_tokenizers = generic email-address
language en {
  default = yes
  filters = lowercase normalizer-icu
}
fts flatcurve {
  substring_search = no
  optimize_limit = 0
}
imap_capability {
  X-TEXT-INDEX = yes
}
quota "User quota" {
  driver = count
}
auth_mechanisms {
  plain = yes
  login = yes
}
service auth {
  unix_listener /var/spool/postfix/private/keel-auth {
    mode = 0660
    user = postfix
    group = postfix
  }
}
namespace inbox {
  inbox = yes
  mailbox Drafts {
    special_use = \Drafts
    auto = subscribe
  }
  mailbox Sent {
    special_use = \Sent
    auto = subscribe
  }
  mailbox Junk {
    special_use = \Junk
    auto = subscribe
  }
  mailbox Trash {
    special_use = \Trash
    auto = subscribe
  }
  mailbox Archive {
    special_use = \Archive
    auto = subscribe
  }
}
service lmtp {
  unix_listener /var/spool/postfix/private/dovecot-lmtp {
    mode = 0600
    user = postfix
    group = postfix
  }
}
protocol lmtp {
  auth_username_format = %{user | lower}
}
CONF
  chmod 0644 "$PANEL_MAIL_DROP_IN"
  doveconf -n >/dev/null || fail "doveconf -n refuses $PANEL_MAIL_DROP_IN"
  postfix check || fail "postfix check refuses the virtual maps under $PANEL_MAIL_MAPS"
}

prepare_panel_ftp() {
  begin "pointing vsftpd at the FTP accounts of panel"
  need vsftpd
  install -d -m 0700 -o root -g root "$PANEL_FTP_DIR" "$PANEL_FTP_USERS"
  [ -f "$PANEL_FTP_PASSWD" ] || install -m 0600 -o root -g root /dev/null "$PANEL_FTP_PASSWD"
  if [ -f "$PANEL_FTP_CONF" ] && [ ! -f "$PANEL_FTP_CONF.orig" ]; then
    cp -p "$PANEL_FTP_CONF" "$PANEL_FTP_CONF.orig"
  fi
  cat >"$PANEL_PAM_DIR/$PANEL_FTP_PAM" <<CONF
auth required pam_pwdfile.so pwdfile=$PANEL_FTP_PASSWD
account required pam_permit.so
CONF
  cat >"$PANEL_FTP_CONF" <<CONF
listen=YES
listen_ipv6=NO
anonymous_enable=NO
local_enable=YES
write_enable=YES
local_umask=022
guest_enable=YES
guest_username=nobody
virtual_use_local_privs=YES
pam_service_name=$PANEL_FTP_PAM
user_config_dir=$PANEL_FTP_USERS
chroot_local_user=YES
allow_writeable_chroot=YES
secure_chroot_dir=/var/run/vsftpd/empty
hide_ids=YES
CONF
  chmod 0644 "$PANEL_PAM_DIR/$PANEL_FTP_PAM" "$PANEL_FTP_CONF"
  vsftpd "$PANEL_FTP_CONF" -v </dev/null >/dev/null || fail "vsftpd refuses $PANEL_FTP_CONF"
}

prepare_panel_signer() {
  begin "setting up the signer of the mail of panel"
  if ! "$OPT/bin/current" panel setup mail --help 2>/dev/null | grep -F rspamd >/dev/null; then
    say "keel $version carries no signer of the mail"
    return
  fi
  if ! "$OPT/bin/current" panel setup mail </dev/null; then
    mail_unsigned=1
    say "warning: the mail receives, but mail programs may be unable to send with the password of a mailbox, and what the programs of this server send goes unsigned; the reason is above" >&2
  elif [ -e "$PANEL_MAIL_OWN_FILTER" ]; then
    mail_filtered=1
  fi
}

start_panel_units() {
  local -a php=() units down=()
  local found
  while IFS= read -r found; do
    php+=("$found")
  done < <(systemctl list-unit-files --type=service --no-legend "$PANEL_PHP_UNITS" | awk '{print $1}')
  if [ "${#php[@]}" -eq 0 ]; then
    fail "php-fpm installed no unit matching $PANEL_PHP_UNITS"
  fi
  units=("${PANEL_UNITS[@]}" "${php[@]}")
  begin "enabling and starting ${units[*]}"
  systemctl enable "${units[@]}"
  systemctl restart "${units[@]}"
  local unit
  for unit in "${units[@]}"; do
    systemctl is-active --quiet "$unit" || down+=("$unit")
  done
  if [ "${#down[@]}" -gt 0 ]; then
    fail "${down[*]} did not start; see journalctl -u ${down[0]}"
  fi
}

run_keel() {
  (cd "$LIB" && runuser -u keel -- env -i HOME="$LIB" USER=keel LOGNAME=keel PATH=/usr/sbin:/usr/bin:/sbin:/bin "$OPT/bin/current" "$@")
}

prepare_database() {
  begin "running the kernel migrations as keel"
  run_keel migrate
  local id
  for id in "${product_ids[@]}"; do
    begin "enabling the product $id"
    case $id in
      panel|dns) run_keel product enable "$id" >/dev/null ;;
      *) run_keel product enable "$id" ;;
    esac
  done
  begin "running the migrations of the enabled products as keel"
  run_keel migrate
}

ready_status() {
  local host=$1 port=$2
  if [ ! -f "$CERT" ]; then
    printf 'no-certificate\n'
    return
  fi
  case $host in
    *:*) host="[$host]" ;;
  esac
  curl -s -o /dev/null -w '%{http_code}' --connect-timeout 5 --max-time 10 --cacert "$CERT" "https://$host:$port/readyz" 2>/dev/null || true
  printf '\n'
}

start_service() {
  begin "starting keel-privileged.service and keel-update.path"
  systemctl start keel-privileged.service keel-update.path
  service_started=1
  begin "starting keel.service and waiting for its readiness notification"
  if ! systemctl start keel.service; then
    journalctl -u keel.service --no-pager -n 40 >&2 || true
    fail "keel.service did not report READY=1 to the service manager; see journalctl -u keel"
  fi
  local host port waited status
  host=$(probe_host)
  port=$(listen_port)
  begin "waiting for /readyz on https://$listen with the certificate $CERT"
  waited=0
  while :; do
    if ! systemctl is-active --quiet keel.service; then
      journalctl -u keel.service --no-pager -n 40 >&2 || true
      fail "keel.service stopped before it was ready; see journalctl -u keel"
    fi
    status=$(ready_status "$host" "$port")
    if [ "$status" = "200" ]; then
      say "ready after ${waited}s"
      return
    fi
    if [ "$waited" -ge "$READY_TIMEOUT" ]; then
      journalctl -u keel.service --no-pager -n 40 >&2 || true
      fail "/readyz did not answer 200 within ${READY_TIMEOUT}s (last status: ${status:-none}); see journalctl -u keel"
    fi
    sleep 1
    waited=$((waited + 1))
  done
}

channel_for_updates() {
  if [ "$channel_given" -eq 0 ] && { [ -n "$binary" ] || [ -n "$requested_version" ]; } && [[ ${version%%+*} == *-* ]]; then
    printf 'beta\n'
  else
    printf '%s\n' "$channel"
  fi
}

set_updates_channel() {
  local wanted answer scope
  wanted=$(channel_for_updates)
  begin "reading the update channel of the panel"
  if answer=$(run_keel ctl settings.get key=update.channel --out table); then
    scope=$(awk '$1 == "scope" { print $2 }' <<<"$answer")
    if [ -n "$scope" ]; then
      updates_channel=$(awk '$1 == "value" { print $2 }' <<<"$answer")
      say "the setting update.channel is already $updates_channel; kept as it is"
      return
    fi
    if [ "$wanted" != "$DEFAULT_CHANNEL" ]; then
      begin "setting the update channel of the panel to $wanted"
      if run_keel ctl settings.set key=update.channel value="$wanted" >/dev/null; then
        updates_channel=$wanted
        return
      fi
    fi
  fi
  if [ "$wanted" = "$DEFAULT_CHANNEL" ]; then
    return
  fi
  updates_missed=$wanted
  say "warning: the update channel was not set to $wanted; run: runuser -u keel -- keel ctl settings.set key=update.channel value=$wanted" >&2
}

certificate_fingerprint() {
  local fingerprint=""
  fingerprint=$(journalctl -u keel.service --no-pager -o cat 2>/dev/null | grep -oE '([0-9A-F]{2}:){31}[0-9A-F]{2}' | tail -n 1) || true
  if [ -z "$fingerprint" ] && command -v openssl >/dev/null 2>&1 && [ -f "$CERT" ]; then
    fingerprint=$(openssl x509 -in "$CERT" -noout -fingerprint -sha256 2>/dev/null | sed 's/^.*=//') || true
  fi
  printf '%s\n' "${fingerprint:-(not found; see journalctl -u keel for the line \"tls certificate\")}"
}

setup_key() {
  local key=""
  local waited=0
  while [ "$waited" -lt 10 ]; do
    key=$(journalctl -u keel.service --no-pager -o cat 2>/dev/null | grep -oE '/setup\?key=kok_[0-9a-f]{64}' | tail -n 1 | sed 's/^.*key=//') || true
    if [ -n "$key" ]; then
      break
    fi
    sleep 1
    waited=$((waited + 1))
  done
  printf '%s\n' "$key"
}

report() {
  local host port name fingerprint key id address
  host=$(shown_host)
  port=$(listen_port)
  name=$(hostname)
  fingerprint=$(certificate_fingerprint)
  key=$(setup_key)
  say ""
  say "keel $version is installed on $(hostname)"
  say ""
  say "  products:     $products"
  if [ "$link_installed" -eq 1 ]; then
    say "  binary:       $OPT/versions/$version/keel (also as $LINK)"
  else
    say "  binary:       $OPT/versions/$version/keel"
  fi
  if [ -z "$binary" ]; then
    say "  release:      $channel channel at $channel_url, manifest signed by the release key"
  fi
  if [ -n "$updates_missed" ]; then
    say "  updates:      the channel $updates_missed was not set; run"
    say "                runuser -u keel -- keel ctl settings.set key=update.channel value=$updates_missed"
  else
    say "  updates:      from the $updates_channel channel (the setting update.channel)"
  fi
  if [ -f "$OPT/versions/$version/config-sample.yaml" ]; then
    say "  config:       $ETC/config.yaml (sample: $OPT/versions/$version/config-sample.yaml)"
  else
    say "  config:       $ETC/config.yaml"
  fi
  if [ "$policy_written" -eq 1 ]; then
    say "  agent policy: $AGENT_POLICY (uid_range $uid_from to $uid_to)"
  else
    say "  agent policy: $AGENT_POLICY (kept from an earlier installation)"
  fi
  say "  data:         $LIB"
  say "  sockets:      $RUN/core.sock (control), $RUN/agent.sock (host agent)"
  say "  units:        keel.service (Type=notify, watchdog), keel-privileged.service and keel-update.path (enabled, running);"
  say "                keel-update.service runs once per update request"
  say "  postgres:     database keel, role keel, peer authentication on $PG_SOCKET_DIR port $pg_port"
  if [ "$products_prepared" -eq 1 ]; then
    for id in "${product_ids[@]}"; do
      case $id in
        panel)
          say "  panel:        ${PANEL_UNITS[*]} and $PANEL_PHP_UNITS enabled and running;"
          say "                sites under $PANEL_WWW, certificates under $PANEL_CERTS, mailboxes under $PANEL_MAILDIRS,"
          say "                FTP accounts through the PAM service $PANEL_FTP_PAM ($PANEL_FTP_CONF.orig keeps the previous $PANEL_FTP_CONF)"
          if [ "$mail_unsigned" -eq 1 ]; then
            say "                mail programs may be unable to send, and the mail the programs of this server send goes unsigned: put right what keel panel setup mail names and run it again"
          elif [ "$mail_filtered" -eq 1 ]; then
            say "                the mail the programs of this server send goes through a filter of this server, so keel does not sign it"
          fi
          ;;
        dns)
          say "  bind:         $DNS_NAMED_UNIT enabled and running; zones under $DNS_ZONES, the index $DNS_INDEX included from $DNS_NAMED_LOCAL"
          ;;
        vm)
          if [ -n "$vm_fault" ]; then
            say "  machines:     not ready, the end of this report says why and what to do"
            continue
          fi
          say "  machines:     libvirt and QEMU from trixie-backports; the storages and the bridges are named in $AGENT_POLICY"
          if [ -n "$vm_missing" ]; then
            say "                machines cannot be made yet, this is missing: $vm_missing"
            say "                keel vm setup --check says how to add it, and keel vm setup takes it in"
          fi
          ;;
      esac
    done
  fi
  say ""
  say "  URL:          https://$host:$port/"
  if listen_unspecified; then
    say "  open to:      every address of this server; to close it, set listen: 127.0.0.1:$port in"
    say "                $ETC/config.yaml, run systemctl restart keel and come in through ssh -L $port:127.0.0.1:$port"
    say "  names:        $name, localhost, 127.0.0.1 and ::1 are the names the certificate carries; a browser"
    say "                reaching the host by another address, $host included, warns about the name as well"
  elif listen_loopback; then
    address=$(first_address)
    say "  tunnel:       the panel answers this server alone; on your computer run"
    say "                ssh -L $port:$host:$port root@${address:-<this server>} and open the setup link there"
  fi
  say "  certificate:  $CERT (self-signed, SHA-256 $fingerprint)"
  if [ -n "$key" ]; then
    say "  setup link:   https://$host:$port/setup?key=$key"
  else
    say "  setup link:   (not found in the journal; journalctl -u keel -o cat | grep setup prints it)"
  fi
  say ""
  say "The setup link creates the first administrator from a login and a password entered in the"
  say "browser. It is valid once and dies with the service: a restart before it is used prints a new"
  say "one in the journal. The URL serves the panel over TLS with the self-signed certificate above;"
  say "a browser warns once and shows the fingerprint, which must match the one printed here. A"
  say "reverse proxy in front trusts $CERT and is named in trusted_proxies of $ETC/config.yaml."
  say "The same login over the API, once the administrator exists:"
  if listen_unspecified; then
    say "  curl -sS --cacert $CERT --resolve \"$name:$port:$host\" -X POST https://$name:$port/api/v1/call/auth.login \\"
  else
    say "  curl -sS --cacert $CERT -X POST https://$host:$port/api/v1/call/auth.login \\"
  fi
  say "    -H 'Content-Type: application/json' -d '{\"login\":\"<the login>\",\"password\":\"<the password>\"}'"
  say ""
  say "Checks:"
  say "  systemctl status keel keel-privileged keel-update.path"
  say "  journalctl -u keel -f"
  say "  ps -eo user,comm | grep keel"
  say "  runuser -u keel -- keel ctl keel.account.list --out table"
  say "  runuser -u keel -- keel product list"
  say "  runuser -u keel -- keel doctor"
  if is_chosen vm; then
    say "  keel agent check --stage running --product vm"
  fi
  say ""
  say "An operator's certificate goes into tls.cert and tls.key of $ETC/config.yaml; ACME arrives with a"
  say "later milestone. The host policy in $AGENT_POLICY is read by keel-privileged.service when a"
  say "product names the host module (see deploy/README.md)."
  report_vm_fault
}

check_node_args() {
  if [ "$node" -eq 0 ]; then
    if [ -n "$node_panel$node_ca$node_key_file" ]; then
      fail "--panel, --ca and --key-file belong to --node"
    fi
    return
  fi
  if [ "$listen_given" -eq 1 ]; then
    fail "--listen does not go with --node: a node opens no port of its own and calls the panel"
  fi
  if [ -z "$node_panel" ] || [ -z "$node_ca" ]; then
    fail "--node needs --panel and --ca; copy the whole command the panel shows when it invites a node"
  fi
  if ! [[ $node_panel =~ ^(\[[0-9a-fA-F:.]+\]|[A-Za-z0-9][A-Za-z0-9._-]*):([0-9]{1,5})$ ]]; then
    fail "--panel must be <name>:<port> or [<ipv6>]:<port>, not \"$node_panel\""
  fi
  if [ "${BASH_REMATCH[2]}" -lt 1 ] || [ "${BASH_REMATCH[2]}" -gt 65535 ]; then
    fail "--panel names the port ${BASH_REMATCH[2]}, which is not between 1 and 65535"
  fi
  if ! [[ $node_ca =~ ^sha256:[0-9a-f]{64}$ ]]; then
    fail "--ca must be sha256: and 64 hexadecimal digits, not \"$node_ca\""
  fi
  if [ -z "$requested_version" ] && [ -z "$binary" ]; then
    fail "--node needs --version, the version of the panel: a node is never newer than its panel"
  fi
  local id
  if [ -n "$products" ]; then
    for id in "${product_ids[@]}"; do
      case " ${NODE_PRODUCTS[*]} " in
        *" $id "*) ;;
        *) fail "the product $id has no part that works on a node; this installer prepares a node for: ${NODE_PRODUCTS[*]}" ;;
      esac
    done
  fi
  if [ -n "$node_key_file" ]; then
    case $node_key_file in
      /*) ;;
      *) node_key_file=$PWD/$node_key_file ;;
    esac
    [ -f "$node_key_file" ] || fail "--key-file $node_key_file is not a file"
  fi
}

has_terminal() {
  (: </dev/tty) 2>/dev/null
}

os_value() {
  sed -nE "s/^$1=[\"']?([^\"']*)[\"']?$/\1/p" "$OS_RELEASE" 2>/dev/null | head -n 1
}

is_version() {
  [[ $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]+)?$ ]]
}

is_enrolled() {
  [ -f "$NODE_CONFIG" ] && [ ! -e "$NODE_STATE/identity.pending.json" ] \
    && grep -qE '^node:[[:space:]]*"?[0-9A-Z]{26}"?[[:space:]]*$' "$NODE_CONFIG"
}

check_node_host() {
  begin "checking the server"
  if [ "$(id -u)" -ne 0 ]; then
    fail "run as root"
  fi
  if [ "$(uname -s)" != "Linux" ]; then
    fail "this is not a Linux host"
  fi
  if in_container; then
    fail "this host is a container; a node is a server or a virtual machine of its own"
  fi
  if [ ! -d "$SYSTEMD_BOOTED" ] || ! command -v systemctl >/dev/null 2>&1; then
    fail "systemd is not the running init; a node needs systemd"
  fi
  if [ "$(os_value ID) $(os_value VERSION_ID)" != "debian 13" ]; then
    fail "a node runs Debian 13, and this server says it is $(os_value PRETTY_NAME)"
  fi
  if [ -z "$binary" ] && [ "$(uname -m)" != "x86_64" ]; then
    fail "the channel publishes $ARCHIVE_TARGET alone; this host is $(uname -m). Pass --binary with a build for it"
  fi
  need apt-get dpkg tar useradd groupadd getent sha256sum install hostname awk base64 sed flock sync
  exec 9>"$NODE_LOCK"
  if ! flock -n 9; then
    fail "another install.sh --node is running on this server"
  fi
  refuse_other_installation
  check_node_user
  find_node_attempt
  if ! command -v curl >/dev/null 2>&1; then
    install_curl=1
  fi
  if [ -z "$binary" ] && ! command -v openssl >/dev/null 2>&1; then
    install_openssl=1
  fi
}

refuse_other_installation() {
  if [ -e "$ETC/config.yaml" ] || [ -e "$LIB" ]; then
    fail "$ETC/config.yaml or $LIB is there, so this server runs a panel or keeps the data of one; a panel uses its own server without enrolling it"
  fi
  if [ -e "$OPT" ] && [ ! -f "$NODE_MARK" ] && [ -n "$(ls -A -- "$OPT")" ]; then
    fail "$OPT already exists and was not made by install.sh --node; this host carries an installation"
  fi
}

check_node_user() {
  local entry uid shell
  entry=$(getent passwd keel) || return 0
  uid=$(awk -F: '{ print $3 }' <<<"$entry")
  if ! [[ $uid =~ ^[0-9]+$ ]] || [ "$uid" -eq 0 ] || [ "$uid" -ge 1000 ]; then
    fail "this server has an account keel with the uid $uid, which is not an account of a service; keel would give it the way to the host agent. Rename the account first"
  fi
  shell=$(awk -F: '{ print $7 }' <<<"$entry")
  case $shell in
    "$NOLOGIN"|/sbin/nologin) ;;
    *) fail "the account keel of this server has the shell \"$shell\", and the account of a node has $NOLOGIN; keel would give whoever logs in the way to the host agent. Rename the account, or close it with usermod --shell $NOLOGIN keel" ;;
  esac
}

find_node_attempt() {
  if [ ! -e "$OPT" ] || [ -z "$(ls -A -- "$OPT")" ]; then
    if [ -e "$AGENT_POLICY" ]; then
      fail "$AGENT_POLICY is left from an earlier installation and may grant more than a node grants; move it away and run the same command again"
    fi
    if [ -z "$node_key_file" ] && ! has_terminal; then
      fail "there is no terminal to ask for the one-time key; give a file with it to --key-file"
    fi
    return
  fi
  if is_enrolled; then
    find_node_update
    return
  fi
  local dir
  local -a found=()
  for dir in "$OPT"/versions/*/; do
    [ -d "$dir" ] || continue
    dir=${dir%/}
    found+=("${dir##*/}")
  done
  if [ "${#found[@]}" -eq 0 ]; then
    return
  fi
  if [ "${#found[@]}" -gt 1 ]; then
    fail "$OPT/versions carries more than one version: ${found[*]}; this is no unfinished installation of a node"
  fi
  if [ -n "$requested_version" ] && [ "${found[0]}" != "$requested_version" ]; then
    fail "the unfinished installation on this server is of keel ${found[0]}, and the command asks for $requested_version. Finish it with --version ${found[0]}, or clear it with $OPT/versions/${found[0]}/deploy/uninstall.sh --purge and start over"
  fi
  version=${found[0]}
  node_kept=1
}

confirm_node() {
  if [ "$node_kept" -eq 1 ]; then
    say "an unfinished installation of this node was found; it goes on with keel $version"
    return
  fi
  say ""
  say "This will make $(hostname) a node of the panel $node_panel:"
  say "  products:   ${products:-none}"
  if [ -n "$binary" ]; then
    say "  binary:     $binary (an override; the manifest signature is not checked)"
  else
    say "  release:    keel $requested_version from $channel_url"
    say "  key:        ${RELEASE_KEY#ed25519 }"
  fi
  say "  authority:  $node_ca"
  say "  paths:      $OPT $ETC $NODE_STATE $RUN"
  say ""
  if [ "$yes" -eq 1 ]; then
    return
  fi
  if ! has_terminal; then
    fail "there is no terminal to ask on; pass --yes to confirm"
  fi
  local answer
  read -r -p 'Type "yes" to continue: ' answer </dev/tty
  if [ "$answer" != "yes" ]; then
    fail "cancelled"
  fi
}

get_node_release() {
  if [ "$node_kept" -eq 1 ]; then
    tmp=$(mktemp -d /tmp/keel-install.XXXXXX)
    staged=$OPT/versions/$version/keel
    if [ "$("$staged" --version 2>&1)" != "keel $version" ]; then
      fail "$staged does not run or is of another version; remove $OPT/versions/$version and run the same command again"
    fi
  else
    ensure_tools
    refuse_other_installation
    opt_installed=1
    install -d -m 0755 -o root -g root "$OPT"
    : >"$NODE_MARK"
    rm -rf "$OPT/staging"
    fetch_release
    if ! is_version "$version"; then
      fail "the binary prints \"$version\" as its version, which is not a semantic version"
    fi
    if [ -n "$requested_version" ] && [ "$version" != "$requested_version" ]; then
      fail "the binary is keel $version, and --version asks for $requested_version"
    fi
  fi
}

check_node_bare() {
  begin "checking whether this server does for a node"
  local -a args=(agent check --stage bare)
  local id
  if [ -n "$products" ]; then
    for id in "${product_ids[@]}"; do
      args+=("--product=$id")
    done
  fi
  "$staged" "${args[@]}" </dev/null || fail "keel $version does not take this server for a node with the products asked for; the lines above say why"
}

install_node_files() {
  begin "installing keel $version under $OPT/versions/$version"
  node_kept=1
  install -d -m 0755 -o root -g root "$OPT/versions" "$OPT/bin"
  if [ ! -d "$OPT/versions/$version" ]; then
    sync -f "$OPT/staging"
    mv "$OPT/staging" "$OPT/versions/$version"
  fi
  ln -sfn "$OPT/versions/$version/keel" "$OPT/bin/current"
  if [ -L "$LINK" ] || [ ! -e "$LINK" ]; then
    ln -sfn "$OPT/bin/current" "$LINK"
  else
    say "$LINK exists and is not a symlink; left alone"
  fi
  install -d -m 0700 -o root -g root "$ETC"
}

ensure_node_user() {
  begin "creating the unix user and group keel, whom the link to the panel runs as"
  if ! getent group keel >/dev/null; then
    groupadd --system keel
  fi
  if ! getent passwd keel >/dev/null; then
    useradd --system --gid keel --home-dir /nonexistent --no-create-home --shell "$NOLOGIN" --comment "keel" keel
  fi
}

render_node_policy() {
  printf 'policy:\n  uid_range: { from: %s, to: %s }\n' "$uid_from" "$uid_to"
}

install_node_policy() {
  if [ -e "$AGENT_POLICY" ]; then
    say "$AGENT_POLICY is there from the attempt before; kept as it is"
  else
    allot_uid_range
    begin "writing the host agent policy $AGENT_POLICY"
    render_node_policy >"$tmp/agent.yaml"
    install -m 0600 -o root -g root "$tmp/agent.yaml" "$AGENT_POLICY.new"
    sync "$AGENT_POLICY.new"
    mv -f "$AGENT_POLICY.new" "$AGENT_POLICY"
    sed 's/^/  /' "$AGENT_POLICY"
  fi
  if ! grep -qE '^  products:' "$AGENT_POLICY"; then
    begin "checking that keel $version reads its policy"
    "$OPT/bin/current" agent check --stage start </dev/null || fail "keel $version does not start with what is on this server; the lines above say why"
  fi
}

install_node_units() {
  begin "installing the units ${NODE_UNITS[*]}"
  local unit
  for unit in "${NODE_UNITS[@]}"; do
    if ! release_file "deploy/systemd/$unit" "$here/systemd/$unit"; then
      fail "the release does not carry deploy/systemd/$unit, so keel $version cannot be a node"
    fi
    install -m 0644 -o root -g root "$OPT/versions/$version/deploy/systemd/$unit" "$UNIT_DIR/$unit"
  done
  printf '%s\n' "[Service]" "OOMScoreAdjust=-900" >"$tmp/keel-node.conf"
  install -d -m 0755 -o root -g root "$NODE_DROP_IN_DIR"
  install -m 0644 -o root -g root "$tmp/keel-node.conf" "$NODE_DROP_IN"
  systemctl daemon-reload
  systemctl enable "$NODE_AGENT_UNIT"
  begin "starting $NODE_AGENT_UNIT"
  systemctl start "$NODE_AGENT_UNIT"
  wait_for_agent
}

agent_listens() {
  systemctl is-active --quiet "$NODE_AGENT_UNIT" && [ -S "$RUN/agent.sock" ]
}

wait_for_agent() {
  local waited=0
  until agent_listens; do
    if [ "$waited" -ge "$NODE_AGENT_TIMEOUT" ]; then
      journalctl -u "$NODE_AGENT_UNIT" --no-pager -n 40 >&2 || true
      fail "$NODE_AGENT_UNIT did not open $RUN/agent.sock within ${NODE_AGENT_TIMEOUT}s; see journalctl -u $NODE_AGENT_UNIT"
    fi
    sleep 1
    waited=$((waited + 1))
  done
}

prepare_node_products() {
  [ -n "$products" ] || return 0
  local id
  for id in "${product_ids[@]}"; do
    begin "preparing this server for $id"
    products_prepared=1
    case $id in
      containers) "$OPT/bin/current" containers setup </dev/null || fail "keel containers setup stopped, and this server is not enrolled; the lines above say why" ;;
      *) fail "there is no step that prepares a node for $id" ;;
    esac
    wait_for_agent
  done
}

enroll_node() {
  begin "enrolling this server at the panel $node_panel"
  local -a args=(agent enroll "--panel=$node_panel" "--ca=$node_ca")
  if [ -n "$node_key_file" ]; then
    args+=("--key-file=$node_key_file")
  fi
  "$OPT/bin/current" "${args[@]}" </dev/null || fail "this server is not enrolled; the lines above say why"
}

report_node() {
  say ""
  say "keel $version is installed on $(hostname), a node of the panel $node_panel"
  say ""
  say "  products:     ${products:-none}"
  say "  binary:       $OPT/versions/$version/keel"
  say "  agent policy: $AGENT_POLICY"
  say "  node:         $NODE_CONFIG, the key of the node under $NODE_STATE"
  say "  units:        ${NODE_UNITS[*]} (enabled, running)"
  say ""
  say "Checks:"
  say "  keel agent status"
  say "  keel agent check --stage running"
  say "  journalctl -u keel-link -f"
}

has_node_parts() {
  local unit
  [ ! -e "$AGENT_POLICY" ] || return 0
  for unit in "${NODE_UNITS[@]}"; do
    [ ! -e "$UNIT_DIR/$unit" ] || return 0
  done
  return 1
}

on_node_exit() {
  local code=$1
  if [ "$node_update" -eq 1 ]; then
    on_update_exit "$code"
  fi
  if [ "$node_done" -eq 0 ]; then
    [ "$code" -ne 0 ] || code=1
    if [ "$node_kept" -eq 1 ] || { [ "$opt_installed" -eq 1 ] && has_node_parts; }; then
      tell_node_leftovers >&2
    elif [ "$opt_installed" -eq 1 ]; then
      rm -rf "$OPT"
      say "install.sh: the installation did not complete; $OPT was removed, and this attempt left nothing of keel on the host. The packages named above, if any, stay installed" >&2
    fi
  fi
  if [ -n "$tmp" ] && [ -d "$tmp" ]; then
    rm -rf "$tmp"
  fi
  exit "$code"
}

tell_node_leftovers() {
  local path kept=$OPT
  for path in "$ETC" "$NODE_STATE" "${NODE_UNITS[@]/#/$UNIT_DIR/}" "$NODE_DROP_IN"; do
    if [ -e "$path" ]; then
      kept+=", $path"
    fi
  done
  if getent passwd keel >/dev/null 2>&1; then
    kept+=", the unix user keel"
  fi
  if [ "$products_prepared" -eq 1 ]; then
    kept+=", the packages and the settings of the products $products"
  fi
  say "install.sh: the installation did not complete; left in place: $kept"
  say "install.sh: run the same command again and it goes on from here."
}

node_value() {
  sed -nE "s/^$1:[[:space:]]*[\"']?([^\"']*)[\"']?$/\1/p" "$NODE_CONFIG" | head -n 1
}

linked_version() {
  local target
  target=$(readlink "$OPT/bin/$1") || return 1
  [[ $target == "$OPT"/versions/*/keel ]] || return 1
  target=${target#"$OPT/versions/"}
  target=${target%/keel}
  is_version "$target" || return 1
  printf '%s\n' "$target"
}

is_older() {
  local code=0 tilde='~'
  dpkg --compare-versions "${1/-/$tilde}" lt "${2/-/$tilde}" || code=$?
  if [ "$code" -gt 1 ]; then
    fail "dpkg does not compare the versions $1 and $2"
  fi
  return "$code"
}

find_node_update() {
  node_update=1
  local panel ca to
  panel=$(node_value panel)
  ca=$(node_value ca)
  if [ "$panel" != "$node_panel" ] || [ "$ca" != "$node_ca" ]; then
    fail "this server is a node of the panel $panel with the authority $ca, and the command names $node_panel with $node_ca. An update keeps the panel; to enrol the node again, run keel agent enroll with --keep"
  fi
  if [ ! -e "$NODE_UPDATE" ]; then
    node_from=$(linked_version current) || fail "$OPT/bin/current does not point at a version under $OPT/versions, so there is nothing to update from"
    node_previous=$(linked_version previous) || node_previous=none
    return
  fi
  if ! { read -r to && read -r node_from && read -r node_previous; } <"$NODE_UPDATE" \
    || ! is_version "$to" || ! is_version "$node_from" \
    || { [ "$node_previous" != "none" ] && ! is_version "$node_previous"; }; then
    fail "$NODE_UPDATE, the record of an update that was cut off, is not one install.sh wrote; look at $OPT/bin and remove it"
  fi
  if [ -n "$requested_version" ] && [ "$requested_version" != "$to" ]; then
    fail "an update of this node to keel $to was cut off, and the command asks for $requested_version. Finish it with --version $to first: it either starts or gives way to keel $node_from"
  fi
  requested_version=$to
  node_resumed=1
}

node_answers() {
  local unit told
  for unit in "${NODE_UNITS[@]}"; do
    systemctl is-active --quiet "$unit" || return 1
  done
  told=$("$OPT/bin/current" agent status </dev/null 2>/dev/null) || true
  grep -q '^agent: answers on ' <<<"$told" && ! grep -q 'the agent that answers is' <<<"$told"
}

is_new_version() {
  if [ "$1" = "$node_from" ]; then
    if ! node_answers; then
      fail "this server is a node with keel $1 already, but ${NODE_UNITS[*]} do not both work and answer; nothing was changed. See keel agent status and journalctl -u $NODE_AGENT_UNIT -u $LINK_UNIT"
    fi
    say "this server is a node with keel $1 already; nothing was changed"
    node_done=1
    return 1
  fi
  if is_older "$1" "$node_from"; then
    fail "keel $1 is older than keel $node_from, which this node runs; the installer does not take a node back"
  fi
}

confirm_update() {
  say ""
  say "This will update $(hostname), a node of the panel $node_panel, from keel $node_from:"
  if [ -n "$binary" ]; then
    say "  binary:     $binary (an override; the manifest signature is not checked)"
  else
    say "  release:    keel $requested_version from $channel_url"
    say "  key:        ${RELEASE_KEY#ed25519 }"
  fi
  say "  The panel has to run this version or a newer one."
  say ""
  if [ "$yes" -eq 1 ]; then
    return
  fi
  if ! has_terminal; then
    fail "there is no terminal to ask on; pass --yes to confirm"
  fi
  local answer
  read -r -p 'Type "yes" to continue: ' answer </dev/tty
  if [ "$answer" != "yes" ]; then
    fail "cancelled"
  fi
}

signed_manifest() {
  [ -f "$1/manifest.json" ] && verify_signed "$1/manifest.json" "$RELEASE_KEY" "$2" 2>/dev/null
}

get_update() {
  rm -rf "$OPT/staging"
  fetch_release
  if ! is_version "$version"; then
    fail "the binary prints \"$version\" as its version, which is not a semantic version"
  fi
  if [ -n "$requested_version" ] && [ "$version" != "$requested_version" ]; then
    fail "the binary is keel $version, and --version asks for $requested_version"
  fi
  if [ "$node_resumed" -eq 0 ]; then
    is_new_version "$version" || return 0
  fi
  if [ -z "$binary" ]; then
    local least
    signed_manifest "$OPT/staging" "$tmp/update.json" || fail "the manifest of keel $version is not signed by the release key"
    least=$(json_string "$tmp/update.json" min_upgrade_from)
    is_version "$least" || fail "the manifest of keel $version does not say which versions it updates"
    if is_older "$node_from" "$least"; then
      fail "keel $version updates keel $least and newer, and this node runs $node_from; update it to $least first"
    fi
  fi
  begin "checking whether keel $version starts with what is on this node"
  "$staged" agent check --stage start </dev/null || fail "keel $version does not start with what is on this node; the lines above say why"
  begin "installing keel $version under $OPT/versions/$version"
  sync -f "$OPT/staging"
  rm -rf "${OPT:?}/versions/$version"
  mv "$OPT/staging" "$OPT/versions/$version"
  printf '%s\n' "$version" "$node_from" "$node_previous" >"$NODE_UPDATE.new"
  sync "$NODE_UPDATE.new"
  mv -f "$NODE_UPDATE.new" "$NODE_UPDATE"
  sync -f "$OPT"
}

point_link() {
  ln -sfn "$OPT/versions/$2/keel" "$OPT/bin/.$1.new" && mv -f "$OPT/bin/.$1.new" "$OPT/bin/$1"
}

refresh_node_units() {
  local file unit
  for file in "$OPT/versions/$1/deploy/systemd"/keel*; do
    unit=${file##*/}
    if [ -f "$file" ] && [ -f "$UNIT_DIR/$unit" ]; then
      install -m 0644 -o root -g root "$file" "$UNIT_DIR/.$unit.new" || return 1
      mv -f "$UNIT_DIR/.$unit.new" "$UNIT_DIR/$unit" || return 1
    fi
  done
}

start_node() {
  local unit deadline
  begin "restarting ${NODE_UNITS[*]} on keel $1"
  refresh_node_units "$1" || return 1
  systemctl daemon-reload || return 1
  for unit in "${NODE_UNITS[@]}"; do
    systemctl restart "$unit" || return 1
  done
  deadline=$((SECONDS + NODE_AGENT_TIMEOUT))
  until node_answers; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 1
  done
}

contract_of() {
  local contract
  signed_manifest "$OPT/versions/$1" "$tmp/contract-$1.json" || return 1
  contract=$(json_number "$tmp/contract-$1.json" contract)
  [ -n "$contract" ] && printf '%s\n' "$contract"
}

why_no_return() {
  local new old
  if [ ! -x "$OPT/versions/$node_from/keel" ]; then
    say "keel $node_from has no binary under $OPT/versions"
  elif ! new=$(contract_of "$version"); then
    say "keel $version has no manifest signed by the release key, so its contract is not known"
  elif ! old=$(contract_of "$node_from"); then
    say "keel $node_from has no manifest signed by the release key, so its contract is not known"
  elif [ "$new" != "$old" ]; then
    say "the return would cross a contract boundary, from the contract $new to $old"
  fi
}

point_back() {
  point_link current "$node_from" || return 1
  if [ "$node_previous" = "none" ]; then
    rm -f "$OPT/bin/previous"
  else
    point_link previous "$node_previous"
  fi
}

return_node() {
  local reason
  journalctl -u "$NODE_AGENT_UNIT" -u "$LINK_UNIT" --no-pager -n 40 >&2 || true
  reason=$(why_no_return)
  if [ -n "$reason" ]; then
    rm -f "$NODE_UPDATE"
    fail "keel $version did not start; it stays the current version: $reason"
  fi
  say "keel $version did not start, returning to keel $node_from" >&2 || true
  point_back || fail "keel $version did not start, and the links under $OPT/bin were not put back to keel $node_from"
  if start_node "$node_from"; then
    rm -f "$NODE_UPDATE"
    fail "keel $version did not start; the node is back on keel $node_from"
  fi
  rm -f "$NODE_UPDATE"
  fail "keel $version did not start; the return to keel $node_from failed too: it is the current version again and does not answer. See journalctl -u $NODE_AGENT_UNIT -u $LINK_UNIT"
}

update_node() {
  if [ "$node_resumed" -eq 1 ]; then
    say "an update of this node from keel $node_from to $requested_version was cut off; it goes on"
  else
    if [ -n "$requested_version" ]; then
      is_new_version "$requested_version" || return 0
    fi
    confirm_update
  fi
  ensure_tools
  if [ "$node_resumed" -eq 1 ] && [ "$("$OPT/versions/$requested_version/keel" --version 2>&1)" = "keel $requested_version" ]; then
    version=$requested_version
    tmp=$(mktemp -d /tmp/keel-install.XXXXXX)
  else
    get_update
    [ "$node_done" -eq 0 ] || return 0
  fi
  begin "making keel $version the current version"
  trap '' HUP PIPE
  node_switched=1
  point_link previous "$node_from"
  point_link current "$version"
  start_node "$version" || return_node
  rm -f "$NODE_UPDATE"
  node_done=1
  prune_versions
  report_update
}

prune_versions() {
  local told
  if told=$("$OPT/bin/current" privileged update prune </dev/null 2>&1); then
    [ -z "$told" ] || say "$told" || true
  else
    say "install.sh: warning: keel $version did not remove the old versions under $OPT/versions: ${told%%$'\n'*}" >&2 || true
  fi
}

report_update() {
  say ""
  say "keel $version is installed on $(hostname), a node of the panel $node_panel; keel $node_from is kept as the previous version"
  say ""
  say "$NODE_CONFIG, $AGENT_POLICY and the key of the node are as they were. What a"
  say "product prepared on this server is as well; keel containers setup, run by hand, renews it."
  say ""
  say "Checks:"
  say "  keel agent status"
  say "  keel agent check --stage running"
}

on_update_exit() {
  local code=$1
  if [ "$node_done" -eq 0 ]; then
    [ "$code" -ne 0 ] || code=1
    if [ -e "$NODE_UPDATE" ]; then
      say "install.sh: the update did not complete; run the same command again and it goes on from here." >&2 || true
    elif [ "$node_switched" -eq 0 ] && [ -n "$node_from" ]; then
      say "install.sh: the node stays on keel $node_from as it was" >&2
    fi
  fi
  rm -rf "$OPT/staging"
  if [ -n "$tmp" ] && [ -d "$tmp" ]; then
    rm -rf "$tmp"
  fi
  exit "$code"
}

install_node() {
  check_node_host
  if [ "$node_update" -eq 1 ]; then
    update_node
    return
  fi
  confirm_node
  refuse_other_installation
  get_node_release
  check_node_bare
  install_node_files
  ensure_node_user
  install_node_policy
  install_node_units
  prepare_node_products
  enroll_node
  node_done=1
  report_node
}

main() {
  parse_args "$@"
  trap on_error ERR
  trap on_exit EXIT
  if [ "$node" -eq 1 ]; then
    install_node
    return
  fi
  check_host
  confirm
  check_panel_packages
  ensure_tools
  fetch_release
  check_vm_release
  ensure_postgres
  ensure_role_and_database
  ensure_user
  allot_uid_range
  check_peer_auth
  install_files
  install_policy
  prepare_products
  install_units
  prepare_database
  start_service
  set_updates_channel
  report
}

version=""
staged=$OPT/staging/keel
pg_port=5432
uid_from=0
uid_to=0
product_ids=()
mail_conflicts=()
vm_args=()
if [ -z "${BASH_SOURCE[0]:-}" ] || [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main "$@"
fi
