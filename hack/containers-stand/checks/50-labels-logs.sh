#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env
owns C8 C9

LABELLED=stand/labelled
LOGLINES=300000
WROTE_MB=$((LOGLINES * 201 / 1024 / 1024))
ctx=$(mktemp -d)

cleanup() {
  "$CLI" rm -f stand_labels stand_logs stand_au_ctl stand_au_sub >/dev/null 2>&1 || true
  "$CLI" rmi -f "$LABELLED" >/dev/null 2>&1 || true
  rm -rf "$ctx"
}
trap cleanup EXIT
pull_or_bail "$IMG_ALPINE" C8 C9

cat >"$ctx/Dockerfile" <<EOF
FROM $IMG_ALPINE
LABEL io.containers.autoupdate=registry
LABEL example.scheduler/enable=true
LABEL example.proxy/enable=true
EOF
run_fact "$CLI" build -t "$LABELLED" "$ctx"

run_fact "$CLI" run -d --name stand_labels \
  --label io.containers.autoupdate= \
  --label example.scheduler/enable= \
  --label example.proxy/enable= \
  "$LABELLED" sleep 3600
labels=$("$CLI" inspect stand_labels --format '{{json .Config.Labels}}')
log "labels: $labels"
empty=$(jq -r '[.["io.containers.autoupdate"], .["example.scheduler/enable"], .["example.proxy/enable"]] | map(. // "" | length) | add' <<<"$labels")
verdict C8 "image labels outside the allowlist are overridden with empty values" \
  "the three overridden labels have total length $empty" \
  "an overridden label kept a non-empty value (total length $empty)" \
  test "$empty" = 0

if [ "$FORMAT" = podman ]; then
  run_fact podman run -d --name stand_au_ctl \
    --label io.containers.autoupdate=local \
    --label PODMAN_SYSTEMD_UNIT=stand-ctl.service "$LABELLED" sleep 3600
  run_fact podman run -d --name stand_au_sub \
    --label io.containers.autoupdate= \
    --label PODMAN_SYSTEMD_UNIT=stand-sub.service "$LABELLED" sleep 3600
  au=$(podman auto-update --dry-run 2>>"$STAND_LOG" || true)
  log "auto-update: $au"
  if grep -q stand_au_sub <<<"$au"; then sub_listed=1; else sub_listed=0; fi
  if ! grep -q stand_au_ctl <<<"$au"; then
    not_proven C8 "podman auto-update ignores the container with the overridden label" \
      "the control with a real autoupdate label did not appear in the dry-run"
  else
    verdict C8 "podman auto-update ignores the container with the overridden label" \
      "the control is listed, the overridden one is not" \
      "the overridden container still appeared in auto-update" \
      test "$sub_listed" = 0
  fi
fi

if [ "$FORMAT" = docker ]; then
  run_fact "$CLI" run -d --name stand_logs \
    --log-driver json-file --log-opt max-size=10m --log-opt max-file=3 \
    "$IMG_ALPINE" sh -c "y=\$(head -c 200 /dev/zero | tr '\\0' x); yes \"\$y\" | head -n $LOGLINES"
  "$CLI" wait stand_logs >>"$STAND_LOG" 2>&1 || true
  dir=$(dirname "$("$CLI" inspect stand_logs --format '{{.LogPath}}')")
  total=$(du -cb "$dir"/*json.log* 2>/dev/null | tail -n1 | cut -f1 || echo 0)
  limit=$((34 * 1024 * 1024))
else
  run_fact podman run -d --name stand_logs \
    --log-driver k8s-file --log-opt max-size=30m \
    "$IMG_ALPINE" sh -c "y=\$(head -c 200 /dev/zero | tr '\\0' x); yes \"\$y\" | head -n $LOGLINES"
  podman wait stand_logs >>"$STAND_LOG" 2>&1 || true
  path=$(podman inspect stand_logs --format '{{.HostConfig.LogConfig.Path}}' 2>/dev/null || true)
  [ -n "$path" ] || path=$(podman inspect stand_logs --format '{{.LogPath}}' 2>/dev/null || true)
  total=$(stat -c '%s' "$path" 2>/dev/null || echo 0)
  limit=$((33 * 1024 * 1024))
fi
total_mb=$((total / 1024 / 1024))
verdict C9 "the log of a container that wrote ${WROTE_MB} MiB stays near the 30 MiB cap" \
  "the log occupies ${total_mb} MiB on disk" \
  "the log grew to ${total_mb} MiB, past the cap" \
  test "$total" -gt 0 -a "$total" -le "$limit"
tail_bytes=$("$CLI" logs --tail 1 stand_logs 2>>"$STAND_LOG" | wc -c || echo 0)
verdict C9 "the tail of the capped log is still readable" \
  "logs --tail 1 returned ${tail_bytes} bytes" "the tail could not be read" \
  test "$tail_bytes" -gt 0
