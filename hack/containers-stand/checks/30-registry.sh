#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env
owns C7

KEEL_SOCK=/run/keel-containers/podman.sock
KEEL_EMPTY=/run/keel-containers/empty-auth.json
UNIT=keel-podman.service
REG=127.0.0.1:5000
PRIV=$REG/private:1
ctx=$(mktemp -d)

cleanup() {
  systemctl stop "$UNIT" >/dev/null 2>&1 || true
  rm -f "/etc/systemd/system/$UNIT"
  systemctl daemon-reload >/dev/null 2>&1 || true
  podman rm -f stand_registry stand_survivor stand_survivor2 >/dev/null 2>&1 || true
  rm -rf /run/keel-containers "$ctx"
}

if [ "$FORMAT" != podman ]; then
  note C7 "client auth file isolation" \
    "Docker's daemon does not read a client auth file; per-pull credentials arrive in the request. The empty-auth-file protection is Podman-specific"
  exit 0
fi

trap cleanup EXIT
require htpasswd podman curl
pull_or_bail "$IMG_REGISTRY" C7
pull_or_bail "$IMG_ALPINE" C7

install -d -m 0755 "$ctx/auth"
htpasswd -Bbn stand standpass >"$ctx/auth/htpasswd"
run_fact podman run -d --name stand_registry -p 127.0.0.1:5000:5000 \
  -v "$ctx/auth:/auth:Z" \
  -e REGISTRY_AUTH=htpasswd \
  -e REGISTRY_AUTH_HTPASSWD_REALM=stand \
  -e REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd \
  "$IMG_REGISTRY"
for _ in $(seq 1 30); do
  curl -sS "http://$REG/v2/" >/dev/null 2>&1 && break
  sleep 1
done

run_fact podman login --tls-verify=false -u stand -p standpass "$REG"
run_fact podman tag "$IMG_ALPINE" "$PRIV"
run_fact podman push --tls-verify=false "$PRIV"
note C7 "root holds a registry login" "credentials for $REG are in the default auth file of root"

install -d -m 0700 /run/keel-containers
printf '{}' >"$KEEL_EMPTY"
write_unit() {
  cat >"/etc/systemd/system/$UNIT" <<EOF
[Unit]
Description=Keel containers podman service

[Service]
Type=exec
Environment=REGISTRY_AUTH_FILE=$KEEL_EMPTY
ExecStartPre=/bin/install -d -m 0700 /run/keel-containers
ExecStart=/usr/bin/podman system service --time=0 unix://$KEEL_SOCK
KillMode=$1
EOF
  systemctl daemon-reload
}
wait_sock() {
  for _ in $(seq 1 30); do
    [ -S "$KEEL_SOCK" ] && return 0
    sleep 1
  done
  return 1
}

write_unit process
systemctl start "$UNIT"
wait_sock || true
mode=$(stat -c '%a' "$KEEL_SOCK" 2>/dev/null || echo none)
verdict C7 "the keel podman socket is private to root" \
  "mode of $KEEL_SOCK is $mode" "mode of $KEEL_SOCK is $mode, not 0600" \
  test "$mode" = 600

podman rmi -f "$PRIV" >/dev/null 2>&1 || true
keel_pull=$(curl -sS --unix-socket "$KEEL_SOCK" \
  -X POST "http://d/v5.0.0/libpod/images/pull?reference=$PRIV&tlsVerify=false" 2>>"$STAND_LOG" || true)
log "keel-socket pull: $keel_pull"
if grep -qiE 'unauthor|authentication required|no basic auth|401' <<<"$keel_pull"; then
  ok C7 "a pull through the keel socket does not use root's login" \
    "the private image was refused: the empty REGISTRY_AUTH_FILE carries no credentials"
else
  fail C7 "a pull through the keel socket does not use root's login" \
    "the pull did not fail with an auth error; see log"
fi

repro=$(curl -sS --unix-socket "$SOCK" \
  -X POST "http://d/v5.0.0/libpod/images/pull?reference=$PRIV&tlsVerify=false" 2>>"$STAND_LOG" || true)
log "default-socket pull: $repro"
if grep -qiE 'unauthor|authentication required|401' <<<"$repro"; then
  note C7 "the default socket also refused here" "see log"
else
  note C7 "the default socket uses root's login" \
    "the same private image pulls through the ordinary podman socket; the keel socket is what blocks it"
fi

podman rmi -f "$PRIV" >/dev/null 2>&1 || true
run_fact podman --url "unix://$KEEL_SOCK" run -d --name stand_survivor "$IMG_ALPINE" sleep 3600
before=$(podman inspect stand_survivor --format '{{.State.Running}}' 2>/dev/null || echo false)
svc_cg=$(awk -F: '/^0::/{print $3}' "/proc/$(systemctl show -p MainPID --value "$UNIT")/cgroup" 2>/dev/null || true)
conmon_pid=$(podman inspect stand_survivor --format '{{.State.ConmonPid}}' 2>/dev/null || true)
ctr_pid=$(podman inspect stand_survivor --format '{{.State.Pid}}' 2>/dev/null || true)
conmon_cg=$(awk -F: '/^0::/{print $3}' "/proc/${conmon_pid}/cgroup" 2>/dev/null || true)
ctr_cg=$(awk -F: '/^0::/{print $3}' "/proc/${ctr_pid}/cgroup" 2>/dev/null || true)
note C7 "where conmon and the container live in the cgroup tree" \
  "service=${svc_cg:-?} conmon=${conmon_cg:-?} container=${ctr_cg:-?}; a separate scope means KillMode does not reach them"
systemctl restart "$UNIT"
sleep 3
after=$(podman inspect stand_survivor --format '{{.State.Running}}' 2>/dev/null || echo false)
verdict C7 "restarting the keel service does not kill its containers (KillMode=process)" \
  "running before=$before after=$after" "the container stopped on restart (before=$before after=$after)" \
  test "$before" = true -a "$after" = true

write_unit control-group
systemctl restart "$UNIT"
wait_sock || true
run_fact podman --url "unix://$KEEL_SOCK" run -d --name stand_survivor2 "$IMG_ALPINE" sleep 3600
systemctl restart "$UNIT"
sleep 3
cg_after=$(podman inspect stand_survivor2 --format '{{.State.Running}}' 2>/dev/null || echo false)
note C7 "control: KillMode=control-group restart outcome" \
  "with control-group the container running=$cg_after after restart (process mode keeps it up)"
