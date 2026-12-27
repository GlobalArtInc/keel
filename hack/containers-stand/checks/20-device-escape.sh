#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env

KEEL_CAP_FLAGS=(--cap-drop ALL)
for _cap in CHOWN DAC_OVERRIDE FOWNER FSETID KILL NET_BIND_SERVICE SETGID SETPCAP SETUID SYS_CHROOT; do
  KEEL_CAP_FLAGS+=(--cap-add "$_cap")
done
STACKS=/srv/containers
SUAPP=$STACKS/sapp
SUDATA=$SUAPP/data
devimg=stand/devesc
ctx=$(mktemp -d)

if [ "$FORMAT" = podman ]; then
  NUMS=(C1a C1c C1d C1e)
else
  NUMS=(C1b C1c C1d C1e)
fi
owns "${NUMS[@]}"

cleanup() {
  for c in stand_a_sub stand_a_ctl stand_b stand_e_sub stand_e_ctl; do
    "$CLI" rm -f "$c" >/dev/null 2>&1 || true
  done
  "$CLI" rmi -f "$devimg" >/dev/null 2>&1 || true
  rm -rf "$ctx" "$STACKS"
  rm -f /srv/keel-stand-node
}
trap cleanup EXIT
require setpriv python3 systemd-run
pull_or_bail "$IMG_ALPINE" "${NUMS[@]}"

rootsrc=$(findmnt -no SOURCE / | sed 's/\[.*\]//')
read -r hmaj hmin < <(stat -L -c '%t %T' "$rootsrc")
MAJ=$((16#$hmaj))
MIN=$((16#$hmin))
note C1c "root block device" "$rootsrc ($MAJ:$MIN)"

cid=$("$CLI" create "$IMG_ALPINE" sleep 3600)
"$CLI" export "$cid" >"$ctx/rootfs.tar" 2>>"$STAND_LOG"
"$CLI" rm -f "$cid" >/dev/null
python3 -I make-device-layer.py "$ctx/rootfs.tar" "$ctx/dev.tar" "$MAJ" "$MIN"
run_fact "$CLI" import "$ctx/dev.tar" "$devimg"

pid_of() { "$CLI" inspect "$1" --format '{{.State.Pid}}' 2>/dev/null || echo 0; }

if [ "$FORMAT" = podman ]; then
  r="0:$RANGE_BASE:$RANGE_SIZE"
  run_fact podman run -d --name stand_a_sub --uidmap "$r" --gidmap "$r" --user "$KEEL_UID:$KEEL_UID" "$devimg" sleep 3600
  run_fact podman run -d --name stand_a_ctl --userns=host --user "$KEEL_UID:$KEEL_UID" "$devimg" sleep 3600
  psub=$(pid_of stand_a_sub)
  pctl=$(pid_of stand_a_ctl)
  ctl=$(open_as "$KEEL_UID" "/proc/$pctl/root/diskdev")
  s1=$(open_as "$KEEL_UID" "/proc/$psub/root/diskdev")
  s2=$(open_as "$PANEL_CLIENT_UID" "/proc/$psub/root/diskdev")
  probe_or_die "$ctl"
  probe_or_die "$s1"
  probe_or_die "$s2"
  rootopts=$(awk '$5 == "/" { print $6 }' "/proc/$pctl/mountinfo" 2>>"$STAND_LOG" || true)
  walk=closed
  if setpriv --reuid="$KEEL_UID" --regid="$KEEL_UID" --clear-groups \
    stat "/proc/$pctl/root/" >>"$STAND_LOG" 2>&1; then
    walk=open
  fi
  log "C1a control=$ctl keel=$s1 panel=$s2 control-root=$walk mount=$rootopts"
  if [ "$s1" = OPEN ] || [ "$s2" = OPEN ]; then
    fail C1a "the separated container device is closed to the server" \
      "a server account reached /proc/<pid>/root/diskdev: keel=$s1 panel=$s2"
  elif [ "$ctl" = OPEN ]; then
    verdict C1a "the separated container device is closed to the server, separation is the gate" \
      "keel=$s1 panel=$s2, while the no-idmap control at matching uid and gid opened it" \
      "expected errno=EACCES for both, got keel=$s1 panel=$s2" \
      test "$s1" = errno=EACCES -a "$s2" = errno=EACCES
  else
    not_proven C1a "the separated container device is closed to the server" \
      "the control at matching uid and gid got $ctl; its /proc/<pid>/root is $walk to that account, root mount options: ${rootopts:-unknown}"
  fi
else
  run_fact "$CLI" run -d --name stand_b --user "$KEEL_UID:$KEEL_UID" "$devimg" sleep 3600
  pb=$(pid_of stand_b)
  res=$(open_as "$KEEL_UID" "/proc/$pb/root/diskdev")
  probe_or_die "$res"
  log "C1b open=$res"
  if [ "$res" = OPEN ]; then
    note C1b "without userns-remap the escape chain reproduces" \
      "a container process at uid $KEEL_UID shares the server number; the server opened /proc/<pid>/root/diskdev"
  else
    note C1b "without userns-remap the escape chain" "open returned $res on this engine; recorded"
  fi
  note C1b "the Keel refusal is not exercised here" \
    "docs/design/15-containers.md keeps shared_ids: refuse; no keel binary is built on this stand"
fi

node=/srv/keel-stand-node
mknod "$node" b "$MAJ" "$MIN" 2>>"$STAND_LOG"
chmod 0666 "$node"
cctl=$(python3 -I "$PROBE" "$node" 2>>"$STAND_LOG" || true)
cdef=$(systemd-run -q --wait --pipe --collect \
  -p PrivateDevices=yes -p DevicePolicy=closed \
  python3 -I "$PROBE" "$node" 2>>"$STAND_LOG" || true)
log "C1c node=$node ($MAJ:$MIN) control=$cctl hardened=$cdef"
if [ "$cctl" != OPEN ]; then
  not_proven C1c "the keel.service hardening denies the device open" \
    "root could not open the real device node even unrestricted (got '$cctl'); the control is void"
else
  verdict C1c "PrivateDevices=yes with DevicePolicy=closed denies keel.service a device node that root opens unrestricted" \
    "unrestricted root opened the node, the hardened unit got $cdef" \
    "the hardened open got '$cdef', not errno=EPERM" \
    test "$cdef" = errno=EPERM
fi

install -d -m 0700 -o root -g root "$STACKS"
install -d -m 0700 -o root -g root "$SUAPP"
install -d -m 0750 "$SUDATA"
chown 1000:1000 "$SUDATA"
cp /bin/true "$SUDATA/suid"
chmod 4755 "$SUDATA/suid"
nobody=$(id -u nobody)
b1=$(open_as "$nobody" "$SUDATA/suid")
b2=$(open_as "$PANEL_CLIENT_UID" "$SUDATA/suid")
chmod 755 "$STACKS" "$SUAPP" "$SUDATA"
a1=$(open_as "$nobody" "$SUDATA/suid")
probe_or_die "$b1"
probe_or_die "$b2"
probe_or_die "$a1"
log "C1d before nobody=$b1 panel=$b2 after=$a1"
if [ "$a1" != OPEN ]; then
  not_proven C1d "the stack folder permissions keep other server accounts out" \
    "opening up the folders did not let nobody in (got $a1)"
else
  verdict C1d "the 0700 stack folders keep other server accounts out of a container folder" \
    "nobody=$b1 panel=$b2 before, OPEN after chmod 755" \
    "a non-owner reached the folder before chmod: nobody=$b1 panel=$b2" \
    test "$b1" = errno=EACCES -a "$b2" = errno=EACCES
fi

run_fact "$CLI" run -d --name stand_e_sub "${KEEL_CAP_FLAGS[@]}" "$IMG_ALPINE" sleep 3600
run_fact "$CLI" run -d --name stand_e_ctl --cap-add MKNOD --cap-add SETFCAP "$IMG_ALPINE" sleep 3600
sub=$("$CLI" exec stand_e_sub sh -c 'mknod /tmp/n b 1 3 2>&1; echo rc=$?' 2>>"$STAND_LOG" || true)
ctl=$("$CLI" exec stand_e_ctl sh -c 'mknod /tmp/n b 1 3 2>&1; echo rc=$?' 2>>"$STAND_LOG" || true)
sub_rc=$(grep -o 'rc=[0-9]*' <<<"$sub" | tail -n1 | cut -d= -f2)
ctl_rc=$(grep -o 'rc=[0-9]*' <<<"$ctl" | tail -n1 | cut -d= -f2)
log "C1e mknod subject=$sub control=$ctl"
if [ "$ctl_rc" != 0 ]; then
  not_proven C1e "mknod inside a container" \
    "the default-cap control did not create the node (rc=$ctl_rc)"
else
  verdict C1e "mknod inside a container with MKNOD dropped fails, the default set allows it" \
    "subject rc=$sub_rc, control rc=0" "subject mknod succeeded (rc=$sub_rc)" \
    test "$sub_rc" != 0
fi

"$CLI" exec stand_e_sub sh -c 'command -v setcap >/dev/null || apk add --no-cache libcap >/dev/null 2>&1 || true'
"$CLI" exec stand_e_ctl sh -c 'command -v setcap >/dev/null || apk add --no-cache libcap >/dev/null 2>&1 || true'
ssub=$("$CLI" exec stand_e_sub sh -c 'setcap cap_net_raw+ep /bin/busybox 2>&1; echo rc=$?' 2>>"$STAND_LOG" || true)
sctl=$("$CLI" exec stand_e_ctl sh -c 'setcap cap_net_raw+ep /bin/busybox 2>&1; echo rc=$?' 2>>"$STAND_LOG" || true)
log "C1e setcap subject=$ssub control=$sctl"
ssub_rc=$(grep -o 'rc=[0-9]*' <<<"$ssub" | tail -n1 | cut -d= -f2)
sctl_rc=$(grep -o 'rc=[0-9]*' <<<"$sctl" | tail -n1 | cut -d= -f2)
if grep -qi 'not found' <<<"$ssub$sctl"; then
  note C1e "setcap could not be exercised" "setcap is absent and libcap could not be fetched; see log"
elif [ "$sctl_rc" != 0 ]; then
  not_proven C1e "setcap inside a container" "the default-cap control did not set the capability (rc=$sctl_rc)"
else
  verdict C1e "setcap inside a container with SETFCAP dropped fails, the default set allows it" \
    "subject rc=$ssub_rc, control rc=0" "subject setcap succeeded (rc=$ssub_rc)" \
    test "$ssub_rc" != 0
fi
