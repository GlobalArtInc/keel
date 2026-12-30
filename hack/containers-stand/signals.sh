# shellcheck shell=bash
# shellcheck disable=SC2034

KERNEL_POLICY=/sys/kernel/security/apparmor
KEEL_PROFILE=$PWD/containers-default.profile

main_process() { "$CLI" inspect --format '{{.State.Pid}}' "$1"; }
label_of() { tr -d '\0' <"/proc/$1/attr/current" | sed -E 's/ \([a-z]+\)$//'; }
is_enforced() { grep -qxF "$1 (enforce)" "$KERNEL_POLICY/profiles"; }
is_under() { [[ $1 == "$2"* ]] && is_enforced "${1%%//&*}"; }

hash_of() {
  local found=("$KERNEL_POLICY/policy/profiles/$1".*/sha256)
  [ "${#found[@]}" = 1 ] && cat "${found[0]}" 2>>"$STAND_LOG"
}
is_one_hash() { [[ $1 =~ ^[0-9a-f]{64}$ ]]; }
is_the_same() { is_one_hash "$1" && [ "$1" = "$2" ]; }
is_another() { is_one_hash "$1" && is_one_hash "$2" && [ "$1" != "$2" ]; }

inside() {
  timeout 60 "$CLI" exec "$1" sh -c "exec 2>&1; $2" sh "${@:3}"
}

inside_says() {
  local expected=$1 said
  shift
  said=$(inside "$@") || true
  log "inside $1: $said"
  [ "$(tail -n 1 <<<"$said")" = "$expected" ]
}

lives() {
  local state
  state=$(awk '/^State:/ {print $2}' "/proc/$1/status" 2>/dev/null)
  [ -n "$state" ] && [ "$state" != Z ]
}
is_gone() { ! lives "$1"; }

works() {
  # shellcheck disable=SC2016
  inside "$1" 'grep -qx sleep "/proc/$(cat /tmp/worker)/comm"'
}

signals_a_neighbour() {
  # shellcheck disable=SC2016
  inside_says 143 "$1" 'sleep 20 >/dev/null 2>&1 & kill -TERM $! && wait $!; echo $?'
}

signals_the_container() {
  # shellcheck disable=SC2016
  inside "$1" 'worker=$(cat /tmp/worker); kill -TERM "$worker" || exit 1
    for i in 1 2 3 4 5; do [ "$(cat /tmp/worker)" = "$worker" ] || exit 0; sleep 1; done
    exit 1'
}

reads_a_neighbour() {
  # shellcheck disable=SC2016
  inside_says /bin/busybox "$1" 'readlink "/proc/$(cat /tmp/worker)/exe"'
}

ends_in_time() {
  # shellcheck disable=SC2016
  inside_says 143 "$1" 'timeout 1 sleep 9; echo $?'
}

shell_of() {
  local main
  main=$(main_process "$1")
  if [ "$(cat "/proc/$main/comm")" = sh ]; then
    printf '%s\n' "$main"
  else
    pgrep -P "$main" -x sh
  fi
}

an_old_process_signals() {
  local shell worker
  shell=$(shell_of "$1") && worker=$(pgrep -n -P "$shell" -x sleep) || return 1
  kill -USR1 "$shell" && eventually 5 is_gone "$worker"
}

what_exec_starts_passes() {
  signals_a_neighbour "$1" && signals_the_container "$1" && reads_a_neighbour "$1" \
    && ends_in_time "$1"
}

stopped_with() {
  local waiter
  "$CLI" wait "$1" >out/stopped 2>>"$STAND_LOG" &
  waiter=$!
  sleep 1
  run_fact "$CLI" stop "$1"
  wait "$waiter" || true
  cat out/stopped
}

ends_by_the_stop() {
  local number=$1 what=$2 since code
  since=$(mark)
  code=$(stopped_with "$3")
  if [ "$code" = 143 ]; then
    ok "$number" "$what" "it ends with 143"
  else
    fail "$number" "$what" "it ends with $code; $(first_denial "$since" || echo "AppArmor says nothing")"
  fi
}

keep_every_refusal() {
  echo 'kernel.printk_ratelimit = 0' >/etc/sysctl.d/99-stand-signals.conf
  run_fact sysctl -p /etc/sysctl.d/99-stand-signals.conf
}
mark() {
  journalctl --sync
  journalctl --no-pager -n 1 -o cat --show-cursor | sed -n 's/^-- cursor: //p' | tail -n 1
}

denials() {
  local since=$1 lines word range=()
  shift
  [ -z "$since" ] || range=(--after-cursor="$since")
  journalctl --sync
  lines=$(journalctl --no-pager -b -o cat "${range[@]}" _TRANSPORT=kernel + _TRANSPORT=audit \
    | sed -nE 's/^.*(apparmor="DENIED")/\1/p') || true
  for word in "$@"; do
    lines=$(grep -F -- "$word" <<<"$lines") || true
  done
  log "refusals of AppArmor after ${since:-the boot}, $*: ${lines:-none}"
  [ -n "$lines" ] && printf '%s\n' "$lines"
}

first_denial() {
  local lines
  lines=$(eventually 5 denials "$@") || return 1
  printf '%s\n' "${lines%%$'\n'*}"
}

passes() {
  local number=$1 what=$2 since said
  shift 2
  since=$(mark)
  if "$@" >>"$STAND_LOG" 2>&1; then
    ok "$number" "$what" "it passes"
    return
  fi
  said=$(first_denial "$since") || said="it does not pass, and AppArmor says nothing"
  fail "$number" "$what" "$said"
}

signals_inside() {
  local number=$1 name=$2 where=$3
  passes "$number" "$where: a process signals its neighbour" signals_a_neighbour "$name"
  passes "$number" "$where: exec signals a process of the container" signals_the_container "$name"
  passes "$number" "$where: exec reads /proc/<pid>/exe of a neighbour" reads_a_neighbour "$name"
  passes "$number" "$where: timeout 1 ends sleep 9" ends_in_time "$name"
  passes "$number" "$where: a process that runs from the start signals its child" \
    an_old_process_signals "$name"
}

has_the_text_of_keel() {
  [ -f "$KEEL_PROFILE" ] && [ "$(grep -cF '//&*' "$KEEL_PROFILE")" = 2 ]
}
load_the_text_of_keel() { run_fact apparmor_parser -Kr <"$KEEL_PROFILE"; }
load_the_text_of_podman() {
  local text
  text=$(grep -vF '//&*' "$KEEL_PROFILE")
  run_fact apparmor_parser -Kr <<<"$text"
}
