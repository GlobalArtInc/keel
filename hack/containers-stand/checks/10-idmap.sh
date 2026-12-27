#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env
owns C4

STACKS=/srv/containers
APP=$STACKS/app
DATA=$APP/data
FILES=/var/lib/keel-containers/files/x

cleanup() {
  for c in stand_c4 stand_c4b stand_two stand_pg stand_nginx; do
    podman rm -f "$c" >/dev/null 2>&1 || true
  done
  podman volume rm -f stand_vol stand_pg_data >/dev/null 2>&1 || true
  rm -rf "$STACKS" "$FILES"
}

if [ "$FORMAT" != podman ]; then
  if [ "$USERNS_REMAP" = true ]; then
    note C4 "id ranges" "$ENGINE runs with userns-remap: one range per daemon, separated from the server but not per container"
  else
    note C4 "id ranges" "$ENGINE has no userns-remap: container ids equal server ids; docs/design/15-containers.md keeps shared_ids: refuse"
  fi
  exit 0
fi

trap cleanup EXIT
require setpriv python3 jq
pull_or_bail "$IMG_ALPINE" C4

BASE=$RANGE_BASE
BASE_B=$((BASE + RANGE_SIZE))
RANGE_A="0:$BASE:$RANGE_SIZE"
RANGE_B="0:$BASE_B:$RANGE_SIZE"

install -d -m 0700 -o root -g root "$STACKS"
install -d -m 0700 -o root -g root "$APP"
install -d -m 0750 "$DATA"
chown 1000:1000 "$DATA"
install -d -m 0700 -o root -g root "$(dirname "$FILES")"
install -d -m 0700 -o root -g root "$FILES"
secret_content="a keel settings file"
sha=$(printf '%s' "$secret_content" | sha256sum | cut -d' ' -f1)
printf '%s' "$secret_content" >"$FILES/$sha"
chmod 0444 "$FILES/$sha"

body=$(jq -n --arg img "$IMG_ALPINE" --arg data "$DATA" --arg files "$FILES" \
  --arg file "$FILES/$sha" --argjson base "$BASE" --argjson size "$RANGE_SIZE" '{
  name: "stand_c4", image: $img, command: ["sleep", "3600"], user: "1000:1000",
  userns: { nsmode: "private" },
  idmappings: {
    HostUIDMapping: false, HostGIDMapping: false,
    UIDMap: [{ container_id: 0, host_id: $base, size: $size }],
    GIDMap: [{ container_id: 0, host_id: $base, size: $size }]
  },
  mounts: [
    { destination: "/data", type: "bind", source: $data, options: ["idmap", "rw"] },
    { destination: "/etc/app/settings", type: "bind", source: $file, options: ["idmap", "ro"] },
    { destination: "/files", type: "bind", source: $files, options: ["idmap", "ro"] }
  ]
}')
code=$(api POST /libpod/containers/create -H 'Content-Type: application/json' \
  -d "$body" -o "$STAND_LOG.create" -w '%{http_code}' 2>>"$STAND_LOG" || true)
cat "$STAND_LOG.create" >>"$STAND_LOG" 2>/dev/null || true
verdict C4 "the libpod create body with userns private, idmappings and idmap binds is accepted" \
  "HTTP $code from /libpod/containers/create" \
  "HTTP $code from /libpod/containers/create; see log" \
  test "$code" = 201

podman start stand_c4 >>"$STAND_LOG" 2>&1 || true
pid=$(podman inspect stand_c4 --format '{{.State.Pid}}' 2>/dev/null || echo 0)
map=$(tr -s ' ' </proc/"$pid"/uid_map 2>/dev/null | sed 's/^ //;s/ $//' || true)
verdict C4 "the kernel maps container uid 0 to the assigned base $BASE" \
  "uid_map is '$map'" "uid_map is '$map', not '0 $BASE $RANGE_SIZE'" \
  test "$map" = "0 $BASE $RANGE_SIZE"

wrote=$(podman exec --user 1000 stand_c4 sh -c 'echo hi >/data/f && cat /data/f' 2>>"$STAND_LOG" || true)
verdict C4 "a process at uid 1000 writes and reads the idmapped folder" \
  "read back '$wrote'" "read back '$wrote', not 'hi'" test "$wrote" = hi

owner=$(stat -c '%u' "$DATA/f" 2>/dev/null || echo -1)
verdict C4 "the folder file keeps the container id 1000 on disk" \
  "owner uid on disk is $owner" "owner uid on disk is $owner, not 1000" test "$owner" = 1000

readfile=$(podman exec --user 1000 stand_c4 cat /etc/app/settings 2>>"$STAND_LOG" || true)
verdict C4 "a settings file mounted one by one is readable inside at uid 1000" \
  "file content matched" "file content was '$readfile'" test "$readfile" = "$secret_content"

viafolder=$(podman exec --user 1000 stand_c4 cat "/files/$sha" 2>>"$STAND_LOG" || true)
verdict C4 "the 0700 files folder itself is not readable at uid 1000 (control)" \
  "reading through the folder gave '$viafolder'" \
  "the folder was readable at uid 1000 ('$viafolder')" test -z "$viafolder"

podman rm -f stand_c4 >>"$STAND_LOG" 2>&1
run_fact podman run -d --name stand_c4b --user 1000 --uidmap "$RANGE_B" --gidmap "$RANGE_B" \
  --mount "type=bind,src=$DATA,dst=/data,idmap" \
  --mount "type=bind,src=$FILES/$sha,dst=/etc/app/settings,idmap,ro" "$IMG_ALPINE" sleep 3600
again=$(podman exec --user 1000 stand_c4b sh -c 'cat /data/f; cat /etc/app/settings' 2>>"$STAND_LOG" || true)
expected=$(printf 'hi\n%s' "$secret_content")
verdict C4 "recreating with a different range still reads the folder and the file" \
  "read the folder line and the settings file back" "read '$again', not '$expected'" \
  test "$again" = "$expected"

podman volume create stand_vol >/dev/null
run_fact podman run -d --name stand_two --user 1000 --uidmap "$RANGE_A" --gidmap "$RANGE_A" \
  -v stand_vol:/data:idmap "$IMG_ALPINE" sh -c 'echo shared >/data/g; sleep 3600'
sleep 1
peer=$(podman run --rm --user 1000 --uidmap "$RANGE_B" --gidmap "$RANGE_B" \
  -v stand_vol:/data:idmap "$IMG_ALPINE" cat /data/g 2>>"$STAND_LOG" || true)
verdict C4 "two containers with different ranges share one idmap volume" \
  "the second read '$peer'" "the second read '$peer', not 'shared'" test "$peer" = shared

pull_or_bail "$IMG_POSTGRES" C4
podman volume create stand_pg_data >/dev/null
run_fact podman run -d --name stand_pg --uidmap "$RANGE_A" --gidmap "$RANGE_A" \
  -e POSTGRES_PASSWORD=stand -v stand_pg_data:/var/lib/postgresql/data:idmap "$IMG_POSTGRES"
ready=1
for _ in $(seq 1 60); do
  podman exec stand_pg pg_isready -U postgres >/dev/null 2>&1 && { ready=0; break; }
  sleep 2
done
if [ "$ready" -eq 0 ]; then
  out=$(podman exec stand_pg psql -U postgres -tAc \
    'create table t(x int); insert into t values (1); select count(*) from t;' 2>>"$STAND_LOG" | tail -n1 || true)
  verdict C4 "postgres initialises and writes on an idmap volume" \
    "select count is '$out'" "select count is '$out', not 1" test "$out" = 1
else
  not_proven C4 "postgres becomes ready on an idmap volume" "pg_isready never succeeded; see log"
fi

pull_or_bail "$IMG_NGINX" C4
run_fact podman run -d --name stand_nginx --uidmap "$RANGE_A" --gidmap "$RANGE_A" "$IMG_NGINX"
served=1
for _ in $(seq 1 30); do
  podman exec stand_nginx wget -qO- http://127.0.0.1/ >/dev/null 2>&1 && { served=0; break; }
  sleep 1
done
verdict C4 "nginx reads its idmapped image layers and serves" \
  "nginx answered on 127.0.0.1" "nginx never answered; see log" test "$served" -eq 0
