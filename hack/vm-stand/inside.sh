#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: inside.sh <phase> [argument]

Runs as root inside the throwaway Debian 13 machine. bin/ beside it holds the keel binary,
built with the products vm and demo, and the deploy directory of the release; run.sh puts them
there, names the phase and restarts the machine between the phases.

install: install.sh prepares a clean server for machines, installed.sh has the checks. Instead of
bin/ there are keel.tar.zst and alone/install.sh.
screen_in <login> <address> <name> <id>, screen_gone <id> <address>: what browser.mjs asks of the
server between its steps; screen_in reads the password of the guest from its input.
before_reboot, after_reboot: a machine of that server runs while the server restarts.
setup, setup_rebooted, volume_gone, volume_back: a server with Keel, an XFS volume and a
bridge br0 without a port of its own.
neighbour, neighbour_rebooted: a server where libvirt of Debian runs a machine of somebody else.
bridge <netplan|ifupdown>, advice, apply, bridged, bridge_rebooted: the lines keel vm setup
--check prints for a bridge, put into the settings of the network as they are.
machine, machine_rebooted: the panel makes machines on this server and starts them again after a
reboot, machine.sh has the checks.
EOF
}

case "${1:-}" in
  install|setup|setup_rebooted|volume_gone|volume_back|neighbour|neighbour_rebooted) ;;
  screen_in|screen_gone|before_reboot|after_reboot) ;;
  upgrade_before|upgrade_update|upgrade_after|upgrade_rebooted|upgrade_rollback) ;;
  upgrade_enable|upgrade_machine|upgrade_back) ;;
  bridge|advice|apply|apply_now|bridged|bridge_rebooted|machine|machine_rebooted) ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac
phase=$1
shift

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/$phase.log
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8

KEEL=/opt/keel/bin/current
POLICY=/etc/keel/agent.yaml
VOLUME=/var/lib/keel-vm/local
MARKS=/run/keel-setup
FLAGS=(--storage "local=$VOLUME" --bridge br0:untagged)
READY=(kvm libvirt isolation storages bridges)
OFFERED=/etc/apt/sources.list.d
FOREIGN=$OFFERED/stand-foreign.sources
NEWER=/srv/stand-newer
GUESTS=/var/lib/stand-guests
OF_LIBVIRTD=(libvirtd.service libvirtd.socket libvirtd-ro.socket libvirtd-admin.socket)
BY_BRIDGE="<interface type='bridge'><source bridge='br0'/><model type='virtio'/></interface>"
BY_LIBVIRT="<interface type='network'><source network='default'/><model type='virtio'/></interface>"
SAID=
STATUS=0

keel_vm() {
  STATUS=0
  SAID=$(timeout 2400 "$KEEL" vm setup "$@" 2>&1 </dev/null) || STATUS=$?
  log "keel vm setup $* ended with $STATUS:"
  log "$SAID"
}
says() { grep -qF -- "$1" <<<"$SAID"; }
ends_well() { keel_vm "$@" && [ "$STATUS" = 0 ]; }
is_refused() {
  local words=$1
  shift
  keel_vm "$@"
  [ "$STATUS" != 0 ] && says "$words"
}
has_nothing_to_change() { ends_well "$@" && says "nothing to change"; }

facts() {
  dpkg-query -W -f '${Package} ${db:Status-Abbrev} ${Version}\n'
  apt-mark showhold
  systemctl list-unit-files --no-legend --no-pager
  systemctl show --property MainPID keel.service keel-privileged.service
  ls /sys/class/net
  { find "$MARKS" -mindepth 1 ! -name lock || true; } 2>/dev/null
  { find /etc /var/lib/keel-vm -printf '%p %u:%g %m %l\n' || true; } 2>/dev/null | sort
  find /etc -type f -print0 | sort -z | xargs -0 sha256sum
}
remember() { facts >"out/facts"; }
is_unchanged() { diff "out/facts" <(facts); }

asks_the_checks() {
  STATUS=0
  timeout 60 "$KEEL" agent check --stage running --product vm --json >"out/check-$phase.json" \
    2>>"$STAND_LOG" || STATUS=$?
  log "keel agent check ended with $STATUS: $(cat "out/check-$phase.json")"
}
rows() { jq -c '[.checks[] | select(.product == "vm") | [.id, .status]]' "out/check-$phase.json"; }
is_ready() {
  local id
  asks_the_checks
  for id in "${READY[@]}"; do
    row_is "$id" ok || return 1
  done
}
rows_are() { asks_the_checks && [ "$(rows)" = "$1" ]; }
row_is() { [ "$(rows | jq -r --arg id "$1" '.[] | select(.[0] == $id)[1]')" = "$2" ]; }
is_green() { asks_the_checks && [ "$STATUS" = 0 ]; }
expect_ready() {
  local id
  eventually 60 is_ready || true
  for id in "${READY[@]}"; do
    verdict "$1-$id" "keel agent check, $id" "ok" "$(jq -r --arg id "$id" \
      '[.checks[] | select(.product == "vm" and .id == $id) | .detail] | join("; ")' \
      "out/check-$phase.json")" row_is "$id" ok
  done
}

tools() {
  run_fact apt-get update -q
  run_fact apt-get install -y -q --no-install-recommends jq zstd ca-certificates iputils-ping
}
runs_machines() {
  if [ -c /dev/kvm ]; then
    ok K1 "/dev/kvm inside the machine of the stand" "there"
  else
    fail K1 "/dev/kvm inside the machine of the stand" \
      "not there: the stand needs another runner, this one passes no virtualization on"
    exit 1
  fi
}
place_keel() {
  id keel >>"$STAND_LOG" 2>&1 || run_fact useradd --system --no-create-home keel
  install -d -m 0755 /opt/keel/bin /opt/keel/versions/stand
  install -m 0755 bin/keel /opt/keel/versions/stand/keel
  ln -sfn /opt/keel/versions/stand/keel "$KEEL"
  install -d -m 0750 -o root -g keel /etc/keel
  install -m 0640 -o root -g keel bin/deploy/agent.yaml "$POLICY"
}
ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json) 2>>"$STAND_LOG"; }
as_keel() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" "$@"); }
ask() { python3 -I ask-agent.py "$1" "$2" 2>>"$STAND_LOG"; }
answers() { ctl keel.product.list | jq -e 'has("data")' >/dev/null; }
install_keel() {
  bash bin/deploy/install.sh --product "$1" --binary "$PWD/bin/keel" --listen 127.0.0.1:1500 --yes \
    2>&1 | sed -E 's/(key=)[^[:space:]]+/\1***/' >>"$STAND_LOG" || return 1
  eventually 90 answers
}

is_the_label() { [ "$(findmnt -no FSTYPE,TARGET "$VOLUME" | xargs)" = "xfs $VOLUME" ]; }
is_not_mounted() { ! mountpoint -q "$VOLUME"; }
volume_disk() { readlink -e /dev/disk/by-id/virtio-keel-vm; }
commands_of_the_screen() {
  printf '%s\n' "mkfs.xfs -L keel-vm $1 && mkdir -p $VOLUME && echo \"LABEL=keel-vm $VOLUME xfs defaults,nofail 0 0\" >> /etc/fstab && mount $VOLUME"
}
makes_the_volume() { bash -c "$(commands_of_the_screen "$1")"; }
leaves_all_without_a_disk() {
  remember
  ! makes_the_volume '/dev/DISK' && is_unchanged && [ ! -e "$VOLUME" ]
}
make_the_volume() {
  if command -v mkfs.xfs >>"$STAND_LOG"; then
    note F1 "mkfs.xfs on a Debian nobody prepared" "there"
  else
    note F1 "mkfs.xfs on a Debian nobody prepared" \
      "not there, the commands of the screen need apt-get install xfsprogs first"
  fi
  verdict F2 "the commands of the screen without mkfs.xfs or a disk" "nothing has changed" \
    "something has changed" leaves_all_without_a_disk
  run_fact apt-get install -y -q --no-install-recommends xfsprogs
  verdict F3 "the commands of the screen with /dev/DISK left in them" \
    "nothing has changed, fstab neither" "something has changed" leaves_all_without_a_disk
  verdict F4 "the commands of the screen with the disk" "they end well" "they do not" \
    makes_the_volume "$(volume_disk)"
  verdict F5 "the volume after them" "XFS at $VOLUME" "it is not there" is_the_label
}
make_the_bridge() {
  cat >/etc/netplan/80-stand.yaml <<EOF
network:
  version: 2
  bridges:
    br0:
      interfaces: []
      addresses: [10.88.0.1/24, "2001:db8:88::1/64"]
      parameters: { stp: false, forward-delay: 0 }
EOF
  chmod 0600 /etc/netplan/80-stand.yaml
  run_fact netplan apply
  eventually 30 test -d /sys/class/net/br0/bridge
}

domain() {
  local name=$1 disks=$2 network=$3 firmware=$4 memory=$5
  cat <<EOF
<domain type='kvm'>
  <name>$name</name>
  <memory unit='MiB'>$memory</memory>
  <vcpu>1</vcpu>
  <os$firmware><type arch='x86_64' machine='q35'>hvm</type></os>
  <features><acpi/><apic/></features>
  <cpu mode='host-passthrough'/>
  <devices>
    $disks
    $network
    <serial type='pty'><log file='/var/log/libvirt/qemu/$name-console.log' append='off'/></serial>
    <channel type='unix'><target type='virtio' name='org.qemu.guest_agent.0'/></channel>
    <graphics type='vnc'><listen type='none'/></graphics>
    <video><model type='virtio'/></video>
    <rng model='virtio'><backend model='random'>/dev/urandom</backend></rng>
  </devices>
</domain>
EOF
}
disk() {
  printf "<disk type='file' device='disk'><driver name='qemu' type='%s'/><source file='%s'/><target dev='%s' bus='virtio'/>%s</disk>" \
    "$1" "$2" "$3" "${4:-}"
}
starts() {
  virsh define "out/$1.xml" && virsh start "$1" && [ "$(virsh domstate "$1" | xargs)" = running ]
}
process_of() { cat "/run/libvirt/qemu/$1.pid"; }
belongs_to_the_user_of_qemu() { [ "$(ps -o user:32= -p "$(process_of "$1")" | xargs)" = libvirt-qemu ]; }
is_confined() {
  local label
  label=$(tr -d '\0' <"/proc/$(process_of "$1")/attr/current")
  log "the label of $1 is $label"
  [ "$label" = "libvirt-$(virsh domuuid "$1" | xargs) (enforce)" ]
}
is_logged() {
  systemctl is-active virtlogd.service && [ -s "/var/log/libvirt/qemu/$1.log" ] \
    && [ -e "/var/log/libvirt/qemu/$1-console.log" ]
}
is_in_the_bridge() { [ -n "$(ls /sys/class/net/br0/brif)" ]; }

foreign_source() {
  cp /usr/share/keyrings/debian-archive-keyring.gpg /usr/share/keyrings/stand-foreign.gpg
  cat >"$FOREIGN" <<EOF
Types: deb
URIs: http://deb.debian.org/debian
Suites: trixie-backports
Components: contrib
Signed-By: /usr/share/keyrings/stand-foreign.gpg
EOF
}
apt_works() { apt-get update -q; }
is_given_back() { is_unchanged && apt_works; }
meets_a_foreign_source() {
  foreign_source
  verdict B1 "apt with backports of somebody else under another key" "it works" "it does not" \
    apt_works
  remember
  verdict B2 "keel vm setup beside that source" "refused, and it names that entry" \
    "it is not refused, or says something else" is_refused "a key of its own"
  verdict B3 "the server after the refusal" "nothing has changed and apt works" \
    "something has changed, or apt does not work" is_given_back
  verdict B4 "keel vm setup --source beside that source" "refused, and it names that entry" \
    "it is not refused, or says something else" is_refused "a key of its own" --source
  verdict B5 "the server after that" "nothing has changed and apt works" \
    "something has changed, or apt does not work" is_given_back
  rm "$FOREIGN" /usr/share/keyrings/stand-foreign.gpg
  run_fact apt-get update -q
}
without_backports() {
  local files=("$OFFERED"/*)
  [ ! -s /etc/apt/sources.list ] || files+=(/etc/apt/sources.list)
  log "the sources of the image:"
  cat "${files[@]}" >>"$STAND_LOG"
  sed -i -E '/^(Suites|deb)/s/[[:space:]]trixie-backports([[:space:]]|$)/\1/' "${files[@]}"
  ! grep -rF trixie-backports /etc/apt
}

is_cut_off() {
  local setup said=out/logs/cut-off.log
  "$KEEL" vm setup "${FLAGS[@]}" >"$said" 2>&1 </dev/null &
  setup=$!
  until grep -qxF '==> restart libvirtd.service' "$said"; do
    kill -0 "$setup" || return 1
    sleep 0.02
  done
  kill -KILL "$setup"
  wait "$setup" || true
  dpkg-query -W libvirt-daemon && cmp out/policy "$POLICY" && [ -e "$MARKS/libvirtd.service.installed" ]
}
asks_libvirt_all_along() {
  python3 -I - >/dev/null 2>&1 <<'EOF' &
import socket
import time

while True:
    with socket.socket(socket.AF_UNIX) as asked:
        try:
            asked.connect("/run/libvirt/libvirt-sock")
        except OSError:
            pass
    time.sleep(0.05)
EOF
  ASKING=$!
}
counts_starts_for_five_minutes() {
  local unit
  for unit in "${OF_LIBVIRTD[@]}"; do
    install -d "/run/systemd/system/$unit.d"
    printf '[Unit]\nStartLimitIntervalSec=5min\n' >"/run/systemd/system/$unit.d/stand.conf"
  done
  run_fact systemctl daemon-reload
}
counts_starts_as_before() {
  local unit
  for unit in "${OF_LIBVIRTD[@]}"; do
    rm -r "/run/systemd/system/$unit.d"
  done
  run_fact systemctl daemon-reload
}
is_started_too_often() {
  local i
  for i in 1 2 3 4 5 6 7 8 9; do
    systemctl restart libvirtd.service || break
    log "start $i of libvirtd went through"
  done
  [ "$(systemctl show --value --property StartLimitIntervalUSec libvirtd.service)" = 5min ] \
    && [ "$(systemctl show --value --property Result libvirtd.service)" = start-limit-hit ]
}
goes_on() { ends_well "${FLAGS[@]}" && says '==> restart libvirtd.service' && says "==> write $POLICY"; }
has_no_marks() { [ "$(ls "$MARKS")" = lock ]; }
packages_from_backports() {
  dpkg-query -W -f '${source:Package} ${Package} ${Version}\n' | grep -F '~bpo13' || true
}
only_the_pinned_are() {
  local found
  found=$(packages_from_backports)
  log "$found"
  grep -q '^libvirt ' <<<"$found" && ! grep -vE '^(libvirt|qemu|seabios) ' <<<"$found"
}
has_no_system_package() {
  [ "$(dpkg-query -W -f '${db:Status-Status}' libvirt-daemon-system 2>/dev/null)" != installed ]
}
has_the_parts() {
  [ -x /usr/sbin/libvirtd ] && [ -x /usr/sbin/virtlogd ] && [ -f /etc/libvirt/qemu.conf ] \
    && getent passwd libvirt-qemu && getent group kvm && systemctl is-enabled libvirtd.service \
    && systemctl is-active libvirtd.socket && systemctl is-active virtlogd.socket
}
agent_is_new() {
  local pid
  pid=$(systemctl show --value --property MainPID keel-privileged.service)
  [ "$pid" != 0 ] && [ "$pid" != "$(cat out/agent-pid)" ]
}
agent_knows() {
  local told
  told=$(ask vm.host.probe '{}')
  log "vm.host.probe: $told"
  jq -e '.ok and (.data.storages | map([.name, .prepared])) == [["local", true]]
    and (.data.bridges | map([.name, .present, .untagged])) == [["br0", true, true]]' <<<"$told"
}
backs_up() {
  local archive=/var/lib/keel/backups/$1.tar.zst left
  as_keel backup --out "$archive" 2>&1 || return 1
  as_keel backup inspect "$archive" >"out/manifest-$1.json" || return 1
  left=$(jq -c '[.leftOut[]?.file]' "out/manifest-$1.json")
  log "left out of the backup: $left"
  [ "$left" = "$2" ] && tar --zstd -xOf "$archive" etc/agent.yaml | cmp - "$POLICY"
}

newer_versions() {
  local name
  mkdir -p "$NEWER"
  for name in libvirt-daemon qemu-utils; do
    printf '%s\n' "Package: $name" "Version: 99:99" "Architecture: amd64" "Maintainer: stand" \
      "Installed-Size: 1" "Filename: ./$name.deb" "Size: 1" \
      "SHA256: $(printf '%s' "$name" | sha256sum | cut -d' ' -f1)" "Description: a newer version" ""
  done >"$NEWER/Packages"
  printf 'deb [trusted=yes] file:%s ./\n' "$NEWER" >"$OFFERED/stand-newer.list"
  apt-get update -q
}
taken_by() {
  local asked=("$@") package source
  apt-get -s "${asked[@]}" >out/simulated || return 1
  sed -nE 's/^(Inst|Remv) ([^ ]+) .*/\2/p' out/simulated | while read -r package; do
    source=$(dpkg-query -W -f '${source:Package}' "$package" 2>/dev/null) || true
    case "$source" in libvirt|qemu|seabios) printf '%s\n' "$package" ;; esac
  done >out/taken
  log "apt-get -s ${asked[*]} takes: $(xargs <out/taken)"
}
takes_none() { taken_by "$@" && [ ! -s out/taken ]; }
takes_some() { taken_by "$@" && [ -s out/taken ]; }

phase_setup() {
  runs_machines
  tools
  verdict K2 "the sources of apt" "without backports, as on a Debian from the installer" \
    "they still name backports" without_backports
  verdict K3 "install.sh with another product than vm" "the panel answers" "it does not" \
    install_keel kube
  cp "$POLICY" out/policy
  verdict A1 "keel agent check before the setup" "one warning, prepared" "it is not so" \
    rows_are '[["prepared","warn"]]'
  verdict A2 "a backup as keel before the setup" "whole" "it fails, or leaves something out" \
    backs_up before '[]'

  remember
  verdict S1 "keel vm setup --check on a clean server" "it ends well" "it does not" \
    ends_well --check
  verdict S2 "what it says" "the command that names the bridge its lines make" "it does not say it" \
    says "keel vm setup --bridge br0:untagged"
  verdict S3 "keel vm setup --check --json" "no refusal, with packages and changes" "it is not so" \
    answers_in_json
  verdict S4 "the server after both" "nothing has changed" "something has changed" is_unchanged
  verdict S5 "keel vm setup with a storage that is not there" "refused" "it is not refused" \
    is_refused "the directory is not there" --storage "local=$VOLUME"
  verdict S6 "the server after that" "nothing has changed" "something has changed" is_unchanged

  make_the_volume
  verdict N1 "a bridge br0 without a port, through netplan" "it is there" "it is not" make_the_bridge
  meets_a_foreign_source

  systemctl show --value --property MainPID keel-privileged.service >out/agent-pid
  counts_starts_for_five_minutes
  asks_libvirt_all_along
  verdict I1 "keel vm setup killed after libvirt was installed" \
    "libvirt is there, agent.yaml as before, the restart is marked" "it is not so" is_cut_off
  verdict I4 "libvirtd, asked for all along while it was installed and restarted by hand" \
    "systemd starts it no more for five minutes" \
    "it still does, so what follows would prove nothing" \
    is_started_too_often
  verdict I2 "the same command once more" "it restarts libvirtd, writes agent.yaml and ends well" \
    "it does not" goes_on
  kill "$ASKING" || true
  verdict I3 "the marks of what was due" "gone" "one is left" has_no_marks
  counts_starts_as_before

  verdict P1 "apt-get check" "every dependency is met" "one is not" apt-get check
  verdict P2 "what came from backports" "libvirt, QEMU and SeaBIOS alone" "something else as well" \
    only_the_pinned_are
  verdict P3 "libvirt-daemon-system" "not installed" "installed" has_no_system_package
  verdict P4 "libvirtd, virtlogd, qemu.conf and the user libvirt-qemu without it" "all there" \
    "something is missing" has_the_parts

  expect_ready C
  verdict C-hold "keel agent check, hold" "ok" "it is not" row_is hold ok
  verdict C-all "keel agent check as a whole" "it ends with 0" \
    "$(jq -c '[.checks[] | select(.status == "fail") | [.product, .id, .detail]]' "out/check-$phase.json")" \
    eventually 60 is_green
  verdict C-agent "the agent after agent.yaml was written" "restarted" "it is not" agent_is_new
  verdict C-probe "vm.host.probe asked as keel" "the storage is prepared, the bridge is there" \
    "the agent does not know them" eventually 30 agent_knows

  remember
  verdict R1 "keel vm setup with the same flags" "nothing to change" "it says something else" \
    has_nothing_to_change "${FLAGS[@]}"
  verdict R2 "keel vm setup without flags" "nothing to change" "it says something else" \
    has_nothing_to_change
  verdict R3 "keel vm setup --check" "nothing to change" "it says something else" \
    has_nothing_to_change --check
  verdict R4 "the server after them" "nothing has changed, the agent was not restarted" \
    "something has changed" is_unchanged
  verdict A3 "a backup as keel after the setup" \
    "whole but for agent.yaml.before-vm, with agent.yaml as it is now" \
    "it fails, or leaves something else out" backs_up after '["agent.yaml.before-vm"]'

  mkdir -p "$GUESTS"
  run_fact qemu-img create -q -f qcow2 "$GUESTS/proof.qcow2" 1G
  domain proof "$(disk qcow2 "$GUESTS/proof.qcow2" vda)" "$BY_BRIDGE" " firmware='efi'" 256 \
    >out/proof.xml
  verdict P5 "a machine with UEFI made by libvirt itself" "it runs" "it does not" starts proof
  verdict P6 "its process" "of the user libvirt-qemu" "of another" belongs_to_the_user_of_qemu proof
  verdict P7 "its process" "confined by AppArmor" "it is not" is_confined proof
  verdict P8 "its journal and its console" "written by virtlogd" "they are not" is_logged proof
  verdict P9 "its network card" "in br0" "it is not" is_in_the_bridge
  run_fact virsh destroy proof
  run_fact virsh undefine proof --nvram

  run_fact newer_versions
  verdict U1 "apt-get -s upgrade with newer versions offered" "libvirt and QEMU stay" \
    "it takes them along" takes_none upgrade
  verdict U2 "apt-get -s dist-upgrade with newer versions offered" "libvirt and QEMU stay" \
    "it takes them along" takes_none dist-upgrade
  verdict U3 "the same without the hold" "it takes them, so the hold keeps them" \
    "it leaves them, so nothing is proven" takes_some --ignore-hold upgrade
  rm -r "$NEWER" "$OFFERED/stand-newer.list"
  run_fact apt-get update -q
}
answers_in_json() {
  "$KEEL" vm setup --check --json >out/told.json 2>>"$STAND_LOG" || return 1
  jq -e '.refusal == null and (.changes | length > 0) and (.packages | index("libvirt-daemon"))
    and .storages == [] and .bridges == []' out/told.json
}

phase_setup_rebooted() {
  verdict T1 "the volume after a reboot" "mounted" "it is not" is_the_label
  eventually 120 answers || true
  expect_ready T
  verdict T2 "keel vm setup after a reboot" "nothing to change" "it says something else" \
    has_nothing_to_change
}

under_the_volume() { find "$VOLUME" -mindepth 1; }
stays_empty() { [ -d "$VOLUME" ] && [ -z "$(under_the_volume)" ]; }
agent_refuses() {
  local answer
  answer=$(ask "$1" "$2") || return 1
  log "$1: $answer"
  jq -e '.ok == false and .error.key == "host.error.io"' <<<"$answer"
}
fetch() {
  jq -nc --arg digest "$(printf stand | sha256sum | cut -d' ' -f1)" '{
    operation: "01ARZ3NDEKTSV4RRFFQ69G5FA1",
    job: {"image-fetch": {storage: "local", url: "https://cloud.debian.org/stand.qcow2",
      addresses: ["194.71.11.173"], digest: $digest, format: "qcow2"}}}'
}
leaves_the_disk_of_the_system_alone() {
  [ "$STATUS" = 0 ] \
    && says "the storage local at $VOLUME: it lies on the volume of the system, which the disks of machines would fill" \
    && says "the server is not ready for machines yet: storages"
}
phase_volume_gone() {
  note W2 "the state of the system without the disk" "$(timeout 180 systemctl is-system-running --wait || true)"
  verdict W3 "the volume" "not mounted, its directory on the disk of the system is there" \
    "it is not so" is_not_mounted
  eventually 120 answers || true
  asks_the_checks
  verdict W4 "keel agent check, storages" "fail" "it is not" row_is storages fail
  verdict W5 "keel agent check as a whole" "it ends with an error" "it ends well" \
    test "$STATUS" != 0
  verdict W6 "vm.storage.prepare asked as keel" "refused" "it is not" \
    agent_refuses vm.storage.prepare '{"storage":"local"}'
  verdict W7 "an image to be fetched into the storage" "refused" "it is not" \
    agent_refuses vm.job.start "$(fetch)"
  keel_vm
  verdict W8 "keel vm setup without the disk" \
    "it does not take the storage on the disk of the system, and ends with 0 since all else is ready" \
    "it does not say so, or ended with $STATUS" leaves_the_disk_of_the_system_alone
  verdict W9 "the directory on the disk of the system" "empty" "$(under_the_volume | xargs)" \
    stays_empty
}
phase_volume_back() {
  verdict V1 "the volume with the disk back" "mounted" "it is not" is_the_label
  eventually 120 answers || true
  expect_ready V
  verdict V2 "keel vm setup with the disk back" "nothing to change" "it says something else" \
    has_nothing_to_change
}

neighbour_lease() {
  virsh net-dhcp-leases default | awk '$4 == "ipv4" { sub("/.*", "", $5); address = $5 } END { print address }'
}
neighbour_answers() {
  local address
  address=$(neighbour_lease)
  [ -n "$address" ] && ping -c 1 -W 2 "$address"
}
neighbour_facts() {
  local pid
  pid=$(process_of neighbour)
  printf 'process %s\n' "$(ps -o pid=,lstart= -p "$pid" | xargs)"
  virsh domstate neighbour
  virsh dominfo neighbour | grep -E '^(UUID|Persistent|Autostart|Max memory):'
  virsh dumpxml --inactive neighbour
  virsh net-dumpxml default
  virsh net-info default | grep -E '^(Active|Persistent|Autostart):'
  ip -4 -o address show dev virbr0 | sed -E 's/ valid_lft.*//'
  printf 'dnsmasq %s\n' "$(cat /run/libvirt/network/default.pid)"
  printf 'libvirt-guests %s\n' "$(systemctl is-enabled libvirt-guests.service)"
  printf 'libvirtd %s\n' "$(systemctl is-enabled libvirtd.service)"
  printf 'held %s\n' "$(apt-mark showhold | xargs)"
  dpkg-query -W -f '${Package} ${Version}\n' 'libvirt*' 'qemu*'
}
remember_the_neighbour() {
  neighbour_facts >out/neighbour
  log "$(cat out/neighbour)"
}
neighbour_is_the_same() { diff out/neighbour <(neighbour_facts) && neighbour_answers; }
runs_in_the_same_process() {
  [ "$(head -n 1 out/neighbour)" = "$(neighbour_facts | head -n 1)" ] \
    && [ "$(virsh domstate neighbour | xargs)" = running ] && neighbour_answers
}
libvirt_is_of_debian() { [[ "$(dpkg-query -W -f '${Version}' libvirt-daemon)" == 11.* ]]; }
libvirt_is_recent() { dpkg --compare-versions "$(dpkg-query -W -f '${Version}' libvirt-daemon)" ge 12.8; }
brings_a_neighbour() {
  virsh net-info default || return 1
  virsh net-autostart default
  [ -d /sys/class/net/virbr0 ] || virsh net-start default
  mkdir -p "$GUESTS"
  mv guest.qcow2 guest-seed.img "$GUESTS/"
  domain neighbour "$(disk qcow2 "$GUESTS/guest.qcow2" vda)$(disk raw "$GUESTS/guest-seed.img" vdb '<readonly/>')" \
    "$BY_LIBVIRT" "" 1024 >out/neighbour.xml
  starts neighbour && virsh autostart neighbour
}
commands_that_upgrade() {
  keel vm setup --source && apt-get update -q \
    && apt-get install -y -q libvirt-daemon qemu-system-x86
}
restarts_the_services() {
  systemctl restart libvirtd.service virtlogd.service && eventually 30 virsh list
}
tells_how_to_finish() {
  tail -n 1 <<<"$SAID" | xargs >out/to-finish
  log "the command of the report: $(cat out/to-finish)"
  says "This server is not ready for machines." && says "setup link:   https://127.0.0.1:1500/setup" \
    && says "run keel vm setup --source, then apt-get update and apt-get install" \
    && [ "$(cat out/to-finish)" = "keel vm setup --storage=local=$VOLUME --bridge=br0:untagged" ]
}
finishes_as_told() {
  STATUS=0
  SAID=$(timeout 2400 bash -c "$(cat out/to-finish)" 2>&1 </dev/null) || STATUS=$?
  log "the command of the report ended with $STATUS:"
  log "$SAID"
  [ "$STATUS" = 0 ]
}
phase_neighbour() {
  runs_machines
  tools
  run_fact apt-get install -y -q libvirt-daemon-system libvirt-clients qemu-system-x86 qemu-utils
  verdict G1 "libvirt before the setup" "the one of Debian 13" "another one" libvirt_is_of_debian
  verdict G2 "a machine of somebody else in the network virbr0" "it runs" "it does not" \
    brings_a_neighbour
  verdict G3 "that machine" "it answers" "it does not" eventually 600 neighbour_answers
  make_the_volume
  verdict N1 "a bridge br0 without a port, through netplan" "it is there" "it is not" make_the_bridge

  remember_the_neighbour
  verdict G4 "install.sh with the product vm beside the libvirt of Debian 13" "it ends well" \
    "it does not" is_installed_at_once
  verdict G5 "its report" "the setup link, why there are no machines yet and the command that finishes" \
    "it says something else" tells_how_to_finish
  verdict G6 "the panel" "it answers" "it does not" eventually 90 answers
  verdict G7 "keel agent check after it" "one warning, prepared" "it is not so" \
    rows_are '[["prepared","warn"]]'

  remember
  verdict H1 "keel vm setup beside the libvirt of Debian 13" \
    "refused, with the commands that upgrade it" "it is not, or says something else" \
    is_refused "run keel vm setup --source, then apt-get update and apt-get install libvirt-daemon qemu-system-x86" \
    "${FLAGS[@]}"
  verdict H2 "the server after the refusal" "nothing has changed" "something has changed" is_unchanged
  verdict H3 "the machine of somebody else" "as it was, and it answers" "it is not" \
    neighbour_is_the_same
  verdict H4 "the commands the refusal gives" "they end well" "they do not" commands_that_upgrade
  verdict H5 "libvirt after them" "12.8 or newer" "older" libvirt_is_recent
  verdict H6 "the machine of somebody else after the upgrade" "the same process, and it answers" \
    "it is not" runs_in_the_same_process

  remember_the_neighbour
  verdict H7 "the command of the report beside the newer libvirt" "it ends well" "it does not" \
    finishes_as_told
  verdict H8 "what it says" "that machines of others are left alone" "it does not say it" \
    says "machines that are not of KeelVM"
  verdict H9 "what it says" "that virbr0 is left alone" "it does not say it" \
    says "virbr0 is a network of libvirt itself"
  verdict H10 "the machine, its network, libvirt-guests, the autostart and the packages" \
    "as they were, and the machine answers" "something is not" neighbour_is_the_same
  run_fact restarts_the_services
  verdict H11 "they after a restart of libvirtd and virtlogd" \
    "as they were, and the machine answers" "something is not" neighbour_is_the_same
  expect_ready H
  verdict H-hold "keel agent check, hold" "warn, since nothing is held" "it is not" \
    row_is hold warn
  remember
  verdict H12 "keel vm setup once more" "nothing to change" "it says something else" \
    has_nothing_to_change "${FLAGS[@]}"
  verdict H13 "the server after that" "nothing has changed" "something has changed" is_unchanged
}
phase_neighbour_rebooted() {
  verdict J1 "the machine of somebody else after a reboot" "it is started, and it answers" \
    "it is not" eventually 600 neighbour_answers
  expect_ready J
}

port() { cat out/port; }
tells_the_console() {
  cat >/etc/systemd/system/stand-tell.service <<EOF
[Unit]
Description=what became of the network, for the log of the stand

[Service]
Type=oneshot
ExecStart=/bin/bash -c 'sleep 45; { ip address; ip route; bridge link; cat /etc/resolv.conf; journalctl --no-pager -b -n 60 -u systemd-networkd -u networking -u cloud-init-local -u cloud-init-network; } >/dev/ttyS0 2>&1'

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable stand-tell.service
}
settings_of_cloud_init() {
  find /etc/netplan /etc/network -name '*cloud-init*' -type f 2>/dev/null | head -n 1
}
network_by_ifupdown() {
  run_fact apt-get install -y -q --no-install-recommends ifupdown
  rm /etc/netplan/*.yaml
  printf '%s\n' "system_info: { network: { renderers: [eni], activators: [eni] } }" \
    >/etc/cloud/cloud.cfg.d/91-stand.cfg
  printf '%s\n' "source /etc/network/interfaces.d/*" "auto lo" "iface lo inet loopback" \
    >/etc/network/interfaces
  mkdir -p /etc/network/interfaces.d
  printf '%s\n' "auto $(port)" "iface $(port) inet static" "    address 10.0.2.15/24" \
    "    dns-nameservers 10.0.2.3" "    gateway 10.0.2.2" >/etc/network/interfaces.d/50-cloud-init
  systemctl disable systemd-networkd.service systemd-networkd.socket \
    systemd-networkd-wait-online.service systemd-resolved.service
  rm -f /etc/resolv.conf
  printf 'nameserver 10.0.2.3\n' >/etc/resolv.conf
  systemctl enable networking.service
}
phase_bridge() {
  runs_machines
  tools
  place_keel
  ip -json -4 route show default | jq -r '.[0].dev' >out/port
  log "the settings of the network of the image:"
  tail -n +1 /etc/netplan/*.yaml >>"$STAND_LOG"
  if [ "$1" = ifupdown ]; then
    network_by_ifupdown >>"$STAND_LOG" 2>&1
  fi
  printf '%s\n' "$1" >out/system
  printf 'updates: { network: { when: [boot-new-instance, boot] } }\n' \
    >/etc/cloud/cloud.cfg.d/90-stand.cfg
  printf '# stand\n' >>"$(settings_of_cloud_init)"
  tells_the_console >>"$STAND_LOG" 2>&1
}
is_written_again() {
  local file
  file=$(settings_of_cloud_init)
  [ -n "$file" ] && grep -q "$(port)" "$file" && ! grep -qx '# stand' "$file"
}
is_for_this_system() {
  case "$(cat out/system)" in
    netplan) says "this server takes its network from /etc/netplan" ;;
    ifupdown) says "this server takes its network from /etc/network/interfaces" ;;
  esac
}
phase_advice() {
  verdict L1 "the settings cloud-init made, after a reboot" "written again, as on some clouds" \
    "they are not, so what follows would prove nothing" is_written_again
  verdict L2 "keel vm setup --check" "it ends well" "it does not" ends_well --check
  printf '%s\n' "$SAID" >out/advice.txt
  verdict L3 "what it prints for a bridge" "lines for what this server uses" \
    "lines for something else, or none" is_for_this_system
}
phase_apply() {
  rm -f out/applied
  systemd-run --quiet --collect --unit=stand-apply --working-directory="$PWD" \
    bash inside.sh apply_now
}
phase_apply_now() {
  local status=0 command
  sleep 3
  python3 network.py "$(cat out/system)" "$(port)" >>"$STAND_LOG" 2>&1 || status=$?
  command=$(grep -oE 'netplan (try|apply)' out/advice.txt | tail -n 1) || true
  if [ "$status" = 0 ] && [ -n "$command" ]; then
    (sleep 15; printf '\n'; sleep 5) | script -qec "$command" out/logs/network.log || status=$?
  fi
  printf '%s\n' "$status" >out/applied
}
network_is_in_the_bridge() {
  local port
  port=$(port)
  [ -e "/sys/class/net/br0/brif/$port" ] && [ "$(cat /sys/class/net/br0/bridge/stp_state)" = 0 ] \
    && ip -4 -o address show dev br0 | grep -qF ' 10.0.2.15/24 ' \
    && [ -z "$(ip -4 -o address show dev "$port")" ] \
    && [ "$(ip -json -4 route show default | jq -r '[.[].dev] | unique | join(" ")')" = br0 ] \
    && getent ahostsv4 deb.debian.org
}
says_where_the_network_is() {
  {
    ip address
    ip route
  } >>"$STAND_LOG"
  verdict "$1" "the address, the route and the card" "in br0, and names are found" "they are not" \
    eventually 60 network_is_in_the_bridge
}
phase_bridged() {
  verdict L4 "the settings and the command it names" "they end well" "they end with an error" \
    test "$(cat out/applied)" = 0
  says_where_the_network_is L5
  verdict L6 "the command the lines end with" "it ends well" "it does not" \
    ends_well --bridge br0:untagged
  asks_the_checks
  verdict L7 "keel agent check, bridges" "ok" "it is not" row_is bridges ok
}
phase_bridge_rebooted() {
  says_where_the_network_is M1
  asks_the_checks
  verdict M2 "keel agent check, bridges" "ok" "it is not" row_is bridges ok
}

keep_journal() {
  journalctl --no-pager -b -u keel-privileged.service -u libvirtd.service -u virtlogd.service \
    -u systemd-networkd.service -u networking.service -u cloud-init-local.service \
    >"out/logs/$phase-journal.log" 2>&1 || true
}
# shellcheck source=hack/vm-stand/machine.sh
. ./machine.sh
# shellcheck source=hack/vm-stand/installed.sh
. ./installed.sh
. ./release.sh
trap keep_journal EXIT
set -e
"phase_$phase" "$@"
