#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env
owns space

cleanup() {
  for c in stand_s1 stand_s2 stand_s3; do
    "$CLI" rm -f "$c" >/dev/null 2>&1 || true
  done
}
trap cleanup EXIT

pull_or_bail "$IMG_NGINX" space
note space "free space is measured where images live" \
  "$GRAPH_ROOT (avail $(df -h --output=avail "$GRAPH_ROOT" 2>/dev/null | tail -n1 | tr -d ' '))"

before=$(du -sb "$GRAPH_ROOT" 2>/dev/null | cut -f1 || echo 0)

if [ "$FORMAT" = podman ]; then
  i=0
  for name in stand_s1 stand_s2 stand_s3; do
    r="0:$((RANGE_BASE + i * RANGE_SIZE)):$RANGE_SIZE"
    run_fact podman run -d --name "$name" --uidmap "$r" --gidmap "$r" "$IMG_NGINX"
    i=$((i + 1))
  done
  note space "graph options" "$(podman info --format '{{.Store.GraphOptions}}' 2>/dev/null || echo none)"
else
  for name in stand_s1 stand_s2 stand_s3; do
    run_fact "$CLI" run -d --name "$name" "$IMG_NGINX"
  done
fi

sleep 3
after=$(du -sb "$GRAPH_ROOT" 2>/dev/null | cut -f1 || echo 0)
grew_mb=$(((after - before) / 1024 / 1024))

if [ "$FORMAT" = podman ]; then
  note space "three containers of one image, three ranges, store growth" \
    "${grew_mb} MiB; small means idmapped mounts share layers, image-sized-per-range means a copy"
else
  note space "three containers of one image, store growth" \
    "${grew_mb} MiB; Docker shares image layers across containers"
fi
