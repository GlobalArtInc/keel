#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh

usage() {
  cat <<EOT
usage: checks/85-signals.sh <podman|podman-bind|docker> <before|after>

Runs inside the throwaway machine as root, at the end of "reboot.sh before", which gives it
\$KEEL_TEST_POLICY, and at the end of "reboot.sh after". Before the reboot the test binary makes five
containers through Keel: signals-a and signals-b, whose processes signal each other, MariaDB,
PostgreSQL and Redis. Both times it asks that a signal inside a container arrives and that one
to another container or to a process of the server does not: by its number and by the user numbers
alone, and to a process of the server by AppArmor alone. With Podman and before the reboot the text of Podman takes the
place of the one Keel loads: first with the service stopped, and the containers start under it as
on a server that had them before, then under the running service. The hash of the profile in the
kernel tells whose text is there.
EOT
}

variant=${1:-}
phase=${2:-}
CLI=${variant%-bind}
case "$variant $phase" in
  "podman before"|"podman after"|"podman-bind before"|"podman-bind after") prefix=containers-default- ;;
  "docker before"|"docker after") prefix=docker-default ;;
  *) usage >&2; exit 2 ;;
esac
# shellcheck source=hack/containers-stand/signals.sh
. signals.sh

export LC_ALL=C
SERVICE=keel-containers.service
ENGINE=/run/keel-containers/podman.sock
MARIADB=$MIRROR/mariadb:11
POSTGRES=$MIRROR/postgres:16
REDIS=$MIRROR/redis:7
DENIED_SIGNAL='operation="signal"'
bystanders=()

name_of() { "$CLI" ps --all --format '{{.Names}}' | grep "^$1-"; }
is_up() { [ "$("$CLI" inspect --format '{{.State.Running}}' "$1")" = true ]; }
is_labelled() { [ "$(label_of "$1")" = "$2" ]; }
revision() { dd if="$KERNEL_POLICY/revision" bs=64 count=1 2>>"$STAND_LOG"; }

cleanup() {
  local pid
  for pid in "${bystanders[@]}"; do kill -KILL "$pid" 2>/dev/null || true; done
  [ "$phase" = after ] || systemctl start "$SERVICE"
}
trap cleanup EXIT

stands_by() {
  "$@" sleep 9000 >/dev/null 2>&1 &
  bystander=$!
  bystanders+=("$bystander")
}
stands_by_under() {
  stands_by aa-exec -p "$1" --
  eventually 5 is_labelled "$bystander" "$1"
}

is_refused_with() {
  local words=$1 target=$2 said
  shift 2
  if said=$("$@" 2>&1); then
    log "not refused: $* said $said"
    return 1
  fi
  log "refused: $* said $said"
  grep -qF "$words" <<<"$said" && lives "$target"
}

make_the_containers() {
  local image
  for image in "$MARIADB" "$POSTGRES" "$REDIS"; do pull "$image"; done
  run_fact env "KEEL_TEST_ENGINE=$CLI" "KEEL_TEST_POLICY=$KEEL_TEST_POLICY" \
    bin/reboot --ignored --nocapture --exact the_containers_that_signal_each_other
}

serves() {
  local name=$1 program=$2 expected=$3 said
  shift 3
  [ "$(cat "/proc/$(main_process "$name")/comm")" = "$program" ] || return 1
  said=$(timeout 30 "$CLI" exec "$name" "$@") || return 1
  [ "$said" = "$expected" ]
}
database() {
  local what=$1 name comm said
  shift
  name=$(name_of "$1")
  shift
  if eventually 120 serves "$name" "$@" >>"$STAND_LOG" 2>&1; then
    ok C14 "$what" "it answers"
    return
  fi
  comm=$(cat "/proc/$(main_process "$name")/comm" 2>>"$STAND_LOG") || comm=nothing
  said=$(first_denial "$born" "$DENIED_SIGNAL" "comm=\"$comm\"") || said="AppArmor says nothing"
  fail C14 "$what" "its first process is still $comm; $said"
}
databases() {
  database MariaDB signals-mariadb mariadbd 1 mariadb -uroot -Nse 'select 1'
  database PostgreSQL signals-postgres postgres 1 psql -U postgres -Atc 'select 1'
  database Redis signals-redis redis-server PONG redis-cli ping
}

knocks() {
  # shellcheck disable=SC2016
  inside "$a" '[ ! -e "/proc/$1" ] || exit 0; kill -TERM "$1"' "$1"
}
by_the_number() {
  local target=$1 what=$2
  verdict C14 "a signal from a container by the number of $what" "no such process, and it lives" \
    "the number is there, or the refusal is another" \
    is_refused_with "No such process" "$target" knocks "$target"
}

as_the_root_of_a() {
  nsenter --user --target "$main_a" --setuid 0 --setgid 0 -- kill -TERM "$1"
}
own_worker_ends() {
  local shell worker
  shell=$(pgrep -P "$main_a" -x sh) && worker=$(pgrep -P "$shell" -x sleep) || return 1
  as_the_root_of_a "$worker" && eventually 5 is_gone "$worker"
}
by_the_users() {
  verdict C14 "the root of a container beside its own process" "its signal arrives" \
    "it does not, so the refusals below prove nothing" own_worker_ends
  verdict C14 "the root of a container beside a process of the server, by the user numbers alone" \
    "not permitted, and it lives" "it is permitted, or the refusal is another" \
    is_refused_with "Operation not permitted" "$plain" as_the_root_of_a "$plain"
  verdict C14 "the root of a container beside another container, by the user numbers alone" \
    "not permitted, and it lives" "it is permitted, or the refusal is another" \
    is_refused_with "Operation not permitted" "$main_b" as_the_root_of_a "$main_b"
}

apparmor_refuses() {
  local as=$1 target=$2 peer=$3 since
  since=$(mark)
  is_refused_with "Permission denied" "$target" aa-exec -p "$as" -- kill -TERM "$target" \
    && eventually 5 denials "$since" "$DENIED_SIGNAL" "profile=\"$own\"" "peer=\"$peer\""
}
ends_its_like() {
  stands_by_under "$1" && aa-exec -p "$1" -- kill -TERM "$bystander" \
    && eventually 5 is_gone "$bystander"
}
by_apparmor() {
  local as=$1
  passes C14 "the root of the server under $as beside a process under the same" ends_its_like "$as"
  verdict C14 "the root of the server under $as beside a process of the server" \
    "AppArmor refuses, and it lives" "AppArmor does not refuse" \
    apparmor_refuses "$as" "$plain" unconfined
  if [ -n "$beside_crun" ]; then
    verdict C14 "the root of the server under $as beside a process under crun" \
      "AppArmor refuses, and it lives" "AppArmor does not refuse" \
      apparmor_refuses "$as" "$beside_crun" crun
  fi
}
ends_without_a_profile() { kill -TERM "$1" && eventually 5 is_gone "$1"; }

outside() {
  stands_by
  plain=$bystander
  by_the_number "$plain" "a process of the server"
  by_the_number "$main_b" "another container"
  local parted="the numbers of processes and of users do"
  if [ "$CLI" = podman ]; then
    by_the_users
  else
    parted="the numbers of processes do"
    note C14 "the user numbers" "containers of Docker share them with the server here"
  fi

  beside_crun=
  if grep -q '^crun ' "$KERNEL_POLICY/profiles"; then
    stands_by_under crun
    beside_crun=$bystander
  else
    not_proven C14 "a process of the server under crun" "the kernel has no profile crun"
  fi
  by_apparmor "$own"
  if [ "$label" != "$own" ]; then
    by_apparmor "$label"
  fi
  note C14 "one container beside another" \
    "AppArmor does not part them, their profile is one; $parted"
  verdict C14 "the same signal without the profile" "the process of the server ends" \
    "it lives, so the refusals above prove nothing" ends_without_a_profile "$plain"
}

is_the_same_run() { [ "$(main_process "$a")" = "$main_a" ]; }
is_at_rest() {
  local earlier
  earlier=$(revision) || return 1
  sleep 35
  log "the revision of the policy: $earlier, then $(revision)"
  [ -n "$earlier" ] && [ "$(revision)" = "$earlier" ]
}
is_refused_inside() {
  local what=$1 since said
  shift
  since=$(mark)
  if "$@" >>"$STAND_LOG" 2>&1; then
    fail C14 "$what" "it passes, so the text of Keel changes nothing"
  elif said=$(first_denial "$since" "$DENIED_SIGNAL" "profile=\"$own\"" "peer=\"$label\""); then
    ok C14 "$what" "$said"
  else
    fail C14 "$what" "it does not pass, and AppArmor says nothing"
  fi
}
started_again() {
  run_fact podman --url "unix://$ENGINE" restart --time 1 "$@"
  local name
  for name in "$@"; do eventually 30 works "$name"; done
}
puts_the_text_of_podman() {
  local expected=$1 earlier found later
  for _ in 1 2 3; do
    earlier=$(revision) || return 1
    load_the_text_of_podman
    found=$(hash_of "$own") || return 1
    later=$(revision) || return 1
    log "the revision $earlier, then $later with the profile $found"
    if [ "$later" = "$((earlier + 1))" ]; then
      is_the_same "$expected" "$found"
      return
    fi
  done
  return 1
}
has_the_profile() { is_the_same "$1" "$(hash_of "$own")"; }
two_texts() {
  local where="a container from before the text of Keel" of_podman of_keel
  if ! has_the_text_of_keel; then
    not_proven C14 "the text of Podman and the text of Keel" "Keel has no text of its own"
    return
  fi
  run_fact systemctl stop "$SERVICE"
  load_the_text_of_podman
  of_podman=$(hash_of "$own") || of_podman=none
  started_again "$a" "$b"
  main_a=$(main_process "$a")
  is_refused_inside "$where: a process signals its neighbour" signals_a_neighbour "$a"
  is_refused_inside "$where: a process that runs from the start signals its child" \
    an_old_process_signals "$a"
  run_fact systemctl start "$SERVICE"
  of_keel=$(hash_of "$own") || of_keel=none
  log "the profile of Podman $of_podman, of Keel $of_keel"
  verdict C14 "the profile in the kernel after the start of the service" \
    "it is not the one of Podman any more" "it is still the one of Podman, or there is none" \
    is_another "$of_podman" "$of_keel"
  signals_inside C14 "$a" "the same container after the start of the service"
  verdict C14 "the container after that" "its first process is the same" "it is another" \
    is_the_same_run
  stops "the other one from before, with an init and idle since, stopped by the engine"

  verdict C14 "the text of Podman loaded under the running service" "it is in the kernel" \
    "it is not there, so the repair below proves nothing" puts_the_text_of_podman "$of_podman"
  passes C14 "under the running service what exec starts signals again within 35 seconds" \
    eventually 35 what_exec_starts_passes "$b"
  verdict C14 "the profile in the kernel after that" "it is the one of Keel again" "it is another" \
    has_the_profile "$of_keel"
  verdict C14 "the policy of the kernel in the next 35 seconds" "nobody loads it again" \
    "it is loaded again and again" is_at_rest
  if an_old_process_signals "$b" >>"$STAND_LOG" 2>&1; then
    note C14 "a process that ran through both changes of the text" \
      "it signals: the kernel follows every change now, so the design has to say so"
  else
    note C14 "a process that ran through both changes of the text" \
      "it stays under the text of Podman: the kernel follows the first change of a stacked label alone"
  fi
  run_fact podman stop "$b"
  verdict C14 "that container, stopped by the engine" "Keel starts it again" "it stays down" \
    eventually 60 is_up "$b"
  eventually 30 works "$b"
  signals_inside C14 "$b" "that container started again"
}

stops() {
  ends_by_the_stop C14 "$1" "$b"
  verdict C14 "that container after that" "Keel starts it again" "it stays down" \
    eventually 60 is_up "$b"
  eventually 30 works "$b"
}

require aa-exec apparmor_parser nsenter pgrep
keep_every_refusal
born=
if [ "$phase" = before ]; then
  born=$(mark)
  make_the_containers
fi
a=$(name_of signals-a)
b=$(name_of signals-b)
eventually 120 works "$a"
eventually 120 works "$b"
main_a=$(main_process "$a")
main_b=$(main_process "$b")
label=$(label_of "$main_a")
own=${label%%//&*}

verdict C14 "the first process of a container of Keel" "$label, enforced" "$label, or not enforced" \
  is_under "$label" "$prefix"
signals_inside C14 "$a" "inside a container"
databases
if said=$(denials "$born" "$DENIED_SIGNAL" "profile=\"$own\""); then
  fail C14 "the containers so far" "AppArmor refused a signal: ${said%%$'\n'*}"
else
  ok C14 "the containers so far" "AppArmor refused none of their signals"
fi
outside
stops "a container with an init, stopped by the engine"
if [ "$CLI" = podman ] && [ "$phase" = before ]; then
  two_texts
fi
