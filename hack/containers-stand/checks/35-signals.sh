#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
# shellcheck source=hack/containers-stand/signals.sh
. signals.sh
engine_env
owns C14

NAME=stand_signals
IDLE=stand_idle
WORKER="trap 'kill -TERM \$worker' USR1; while :; do sleep 8000 & worker=\$!; echo \$worker >/tmp/worker; wait \$worker; done"

cleanup() {
  "$CLI" rm -f "$NAME" "$IDLE" >/dev/null 2>&1 || true
  if [ "$FORMAT" = podman ] && has_the_text_of_keel; then
    load_the_text_of_podman || true
  fi
}
trap cleanup EXIT
require apparmor_parser journalctl
keep_every_refusal
pull_or_bail "$IMG_ALPINE" C14

hash_of() {
  local found=("$KERNEL_POLICY/policy/profiles/$1".*/sha256)
  [ "${#found[@]}" = 1 ] && cat "${found[0]}" 2>>"$STAND_LOG"
}
is_one_hash() { [[ $1 =~ ^[0-9a-f]{64}$ ]]; }
is_the_same() { is_one_hash "$1" && [ "$1" = "$2" ]; }
is_another() { is_one_hash "$1" && is_one_hash "$2" && [ "$1" != "$2" ]; }

run_fact "$CLI" run -d --name "$NAME" --security-opt no-new-privileges "$IMG_ALPINE" sh -c "$WORKER"
eventually 30 works "$NAME"
label=$(label_of "$(main_process "$NAME")")
note C14 "a container with no-new-privileges" "its processes are labelled $label"

if [ "$FORMAT" = docker ]; then
  verdict C14 "the profile of the container" "$label, enforced" "$label, or not enforced" \
    is_under "$label" docker-default
  signals_inside C14 "$NAME" "past Keel"
  exit 0
fi

own=${label%%//&*}
verdict C14 "the profile of the container" "$own, enforced" "$label, or not enforced" \
  is_under "$label" containers-default-
since=$(mark)
if what_exec_starts_passes "$NAME" >>"$STAND_LOG" 2>&1; then
  note C14 "past Keel: signals inside the container" \
    "they pass, so the two rules of Keel are not needed any more"
elif said=$(first_denial "$since" 'operation="signal"' "profile=\"$own\""); then
  note C14 "past Keel: signals inside the container" "$said"
else
  fail C14 "past Keel: signals inside the container" "they do not pass, and AppArmor says nothing"
fi

if ! has_the_text_of_keel; then
  not_proven C14 "the text Keel loads" "there is no text with two rules for a stacked label"
  exit 0
fi
verdict C14 "the text Keel loads" "it names $own" "it names another profile, so it has to be updated" \
  grep -q "^profile $own flags=" "$KEEL_PROFILE"
run_fact podman run -d --init --stop-timeout 5 --name "$IDLE" --security-opt no-new-privileges \
  "$IMG_ALPINE" sh -c "$WORKER"
eventually 30 works "$IDLE"
loaded=$(hash_of "$own") || loaded=none
load_the_text_of_podman
bare=$(hash_of "$own") || bare=none
verdict C14 "the text Keel loads, without its two rules" "it is the text of Podman" \
  "it differs from the text of Podman, so it has to be updated" is_the_same "$loaded" "$bare"
load_the_text_of_keel
whole=$(hash_of "$own") || whole=none
log "the text of Podman $loaded, without the two rules $bare, with them $whole"
verdict C14 "the text Keel loads" "it differs from the text of Podman" "the kernel sees no difference" \
  is_another "$loaded" "$whole"
signals_inside C14 "$NAME" "the text of Keel under a running container"
ends_by_the_stop C14 "a container with an init, made before the text of Keel is loaded" "$IDLE"
