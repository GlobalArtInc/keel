#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env
owns inspect

OUTDIR=${STAND_OUT_INSPECT:-/run/stand/inspect}
mkdir -p "$OUTDIR"
names=()

cleanup() {
  for n in "${names[@]}" stand_peer; do
    "$CLI" rm -f "$n" >/dev/null 2>&1 || true
  done
  "$CLI" volume rm -f stand_insp_v stand_vopts >/dev/null 2>&1 || true
  "$CLI" network rm stand_net >/dev/null 2>&1 || true
}
trap cleanup EXIT
pull_or_bail "$IMG_ALPINE" inspect

"$CLI" volume create stand_insp_v >/dev/null
"$CLI" volume create --opt type=none --opt o=bind --opt device=/etc stand_vopts >/dev/null 2>>"$STAND_LOG" || true
"$CLI" network create stand_net >/dev/null 2>>"$STAND_LOG" || true
run_fact "$CLI" run -d --name stand_peer "$IMG_ALPINE" sleep 3600

scrub() {
  jq 'walk(
    if type == "object" then with_entries(
      (if (.key | test("^(MacAddress|SandboxKey|SandboxID|EndpointID|ResolvConfPath|HostsPath|HostnamePath)$"))
       then .value = "" else . end)
      | (.key |= (if test("([0-9]{1,3}[.]){3}[0-9]{1,3}") then "x.x.x.x" else . end)))
    elif type == "string" then (if test("([0-9]{1,3}[.]){3}[0-9]{1,3}") then "" else . end)
    else . end)'
}

captured=0
save() {
  local label=$1 json=$2
  [ -n "$json" ] || return 0
  if scrub <<<"$json" >"$OUTDIR/${ENGINE}-${label}.json" 2>>"$STAND_LOG"; then
    captured=$((captured + 1))
  else
    printf '%s' "$json" >"$OUTDIR/${ENGINE}-${label}.raw.json"
  fi
}
fetch() { curl -sS --unix-socket "$SOCK" "http://d$1" 2>>"$STAND_LOG" || true; }
save_file() {
  local label=$1 path=$2
  [ -n "$path" ] && [ -f "$path" ] || { note inspect "config $label" "no OCI config at '${path:-unset}'"; return 0; }
  if scrub <"$path" >"$OUTDIR/${ENGINE}-${label}.json" 2>>"$STAND_LOG"; then
    captured=$((captured + 1))
  fi
}
oci_config() { podman inspect "$1" --format '{{.OCIConfigPath}}' 2>>"$STAND_LOG" || true; }

declare -A ARGS=(
  [simple]=""
  [volume]="-v stand_insp_v:/data"
  [volume-opts]="-v stand_vopts:/mnt"
  [port]="-p 127.0.0.1:19090:80"
  [privileged]="--privileged"
  [server-net]="--network host"
  [server-pid]="--pid host"
  [extra-cap]="--cap-add NET_ADMIN"
  [etc-mount]="-v /etc:/etc:ro"
  [device]="--device /dev/null:/dev/xnull"
  [no-seccomp]="--security-opt seccomp=unconfined"
  [engine-socket]="-v $SOCK:/engine.sock"
  [container-net]="--network container:stand_peer"
)
if [ "$FORMAT" = podman ]; then
  ARGS[userns]="--uidmap 0:$RANGE_BASE:$RANGE_SIZE --gidmap 0:$RANGE_BASE:$RANGE_SIZE"
fi

for case in "${!ARGS[@]}"; do
  name="stand_i_$case"
  names+=("$name")
  if [ "$FORMAT" = podman ]; then
    # shellcheck disable=SC2086
    if ! podman create --name "$name" ${ARGS[$case]} "$IMG_ALPINE" sleep 3600 >>"$STAND_LOG" 2>&1; then
      note inspect "case $case" "the engine refused to create it; recorded, no snapshot"
      continue
    fi
    podman init "$name" >>"$STAND_LOG" 2>&1 || note inspect "case $case" "podman init failed; see log"
    save_file "${case}.config.init" "$(oci_config "$name")"
    podman start "$name" >>"$STAND_LOG" 2>&1 || true
    save "${case}.compat" "$(fetch "/${COMPAT_API}/containers/$name/json")"
    save "${case}.libpod" "$(fetch "/${API}/libpod/containers/$name/json")"
    save_file "${case}.config.started" "$(oci_config "$name")"
    podman stop -t 1 "$name" >>"$STAND_LOG" 2>&1 || true
    save_file "${case}.config.stopped" "$(oci_config "$name")"
  else
    # shellcheck disable=SC2086
    if ! "$CLI" run -d --name "$name" ${ARGS[$case]} "$IMG_ALPINE" sleep 3600 >>"$STAND_LOG" 2>&1; then
      note inspect "case $case" "the engine refused to create it; recorded, no snapshot"
      continue
    fi
    save "${case}.compat" "$(fetch "/${COMPAT_API}/containers/$name/json")"
  fi
done

save "volume.compat" "$(fetch "/${COMPAT_API}/volumes/stand_vopts")"
netjson=$(fetch "/${COMPAT_API}/networks/stand_net")
if ! grep -q '"Name"' <<<"$netjson"; then
  netjson=$("$CLI" network inspect stand_net 2>>"$STAND_LOG" | jq '.[0]' 2>>"$STAND_LOG" || true)
fi
save "network.compat" "$netjson"
if [ "$FORMAT" = podman ]; then
  save "volume.libpod" "$(fetch "/${API}/libpod/volumes/stand_vopts/json")"
  save "network.libpod" "$(fetch "/${API}/libpod/networks/stand_net/json")"
fi

verdict inspect "inspect snapshots were captured for keel-containers-rules" \
  "$captured snapshots written to inspect/" "no snapshots were captured" \
  test "$captured" -gt 0

leak=$(grep -rlE '(^|[^0-9.])(10|192[.]168|172[.](1[6-9]|2[0-9]|3[01]))[.][0-9]{1,3}[.][0-9]{1,3}' "$OUTDIR" 2>/dev/null | head -n1 || true)
verdict inspect "the snapshots carry no real private addresses" \
  "no private address literals remain" "a private address literal remains in ${leak:-a snapshot}" \
  test -z "$leak"
