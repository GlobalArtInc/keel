#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh

usage() {
  cat <<EOT
usage: checks/80-terminal.sh <podman|podman-bind|docker>

Runs inside the throwaway machine as root after "reboot.sh before", which leaves there the
keel binary, its policy and the containers made through Keel. It starts keel-privileged.service
as a release ships it and opens terminals through containers.terminal with terminal.py, which
connects as the account keel and speaks the protocol of the panel. The service is removed at
the end, and keel-containers.service runs on.
EOT
}

engine=${1:-}
engine=${engine%-bind}
case "$engine" in
  podman) engine_socket=/run/keel-containers/podman.sock ;;
  docker) engine_socket=/run/docker.sock ;;
  *) usage >&2; exit 2 ;;
esac

SOCKET=/run/keel/agent.sock
AGENT=keel-privileged.service
UNIT=/etc/systemd/system/$AGENT
SERVICE=keel-containers.service
TYPED=typed-$RANDOM-$RANDOM
ANSWERS=(say 'expr 600 \* 71' see 42600)
ANSWERS_AGAIN=(say 'expr 700 \* 71' see 49700)
DEAF=(say "trap '' HUP")

cleanup() {
  journalctl --no-pager -b -u "$AGENT" >out/logs/terminal-agent.log 2>&1 || true
  "$engine" rm --force terminal-socket terminal-violator terminal-foreign >>"$STAND_LOG" 2>&1 || true
  systemctl stop "$AGENT" >>"$STAND_LOG" 2>&1 || true
  rm -f "$UNIT"
  systemctl daemon-reload
  systemctl start "$SERVICE"
}

start_agent() {
  id keel >>"$STAND_LOG" 2>&1 || run_fact useradd --system --no-create-home keel
  install -m 0644 "bin/$AGENT" "$UNIT"
  run_fact systemctl daemon-reload
  run_fact systemctl start "$AGENT"
}

id_of() { "$engine" inspect "$1" | jq -r '.[0].Id'; }
is_up() { [ "$("$engine" inspect --format '{{.State.Running}}' "$1")" = true ]; }
started_at() { "$engine" inspect --format '{{.State.StartedAt}}' "$own"; }
is_the_same_run() { is_up "$own" && [ "$(started_at)" = "$run" ]; }
restart_own() { run_fact "$engine" restart -t 1 "$own" && eventually 60 is_up "$own"; }

ends() {
  local expected=$1 container=$2 heard
  shift 2
  heard=$(python3 -I terminal.py "$SOCKET" "$container" "$@") || return 1
  log "the terminal: $heard"
  [ "$heard" = "$expected" ]
}
is_refused() { ends "refused containers.$1" "$2" "$3"; }

shells() {
  local processes
  processes=$("$engine" exec "$own" ps -o args) || return 1
  grep -c '/bin/sh$' <<<"$processes" || true
}
has_no_shell() { [ "$(shells)" = 0 ]; }
shells_on_the_server() {
  local place
  for place in /proc/[0-9]*; do
    if [ "$(tr '\0' ' ' 2>/dev/null <"$place/cmdline")" = "/bin/sh " ] \
      && grep -qsF "$own" "$place/cgroup"; then
      printf '%s\n' "${place#/proc/}"
    fi
  done
}
stays() {
  ! eventually 10 has_no_shell || return 1
  left=$(shells_on_the_server)
  log "the shell that is left: $left"
  [[ $left =~ ^[0-9]+$ ]]
}
left_is_gone() { [ -n "$left" ] && [ ! -e "/proc/$left" ]; }

is_not_in_the_journal() {
  local journal
  journal=$(journalctl --no-pager -b -o cat -u "$AGENT")
  grep -qF 'containers.terminal' <<<"$journal" && ! grep -qF "$TYPED" <<<"$journal"
}

mkdir -p out/logs
name=$("$engine" ps --format '{{.Names}}' | grep '^asking-')
own=$(id_of "$name")
sees_the_shell="$engine exec $own ps -o args | grep -q '/bin/sh\$'"
trap cleanup EXIT
start_agent
eventually 30 is_refused failed.no_shell "$own" bash

verdict T1 "a command in an own container" "its output comes back" "it does not" \
  ends "exited 0" "$own" sh "${ANSWERS[@]}" say "echo $TYPED" say exit
verdict T1 "the window" "80x24, then 100x30" "the shell sees another size" \
  ends "exited 0" "$own" sh ask 'stty size' '24 80' size 100x30 ask 'stty size' '30 100' say exit
verdict T1 "exit 7" "the code is 7" "it is another" ends "exited 7" "$own" sh say 'exit 7'
verdict T1 "a long output before the end" "all of it, then the code" "it is cut" \
  ends "exited 3" "$own" sh say 'seq 1 100000; exit 3' see 99999 see 100000
verdict T1 "bytes that are no frame" "the agent ends the terminal and says why" "it does not" \
  ends misused "$own" sh "${ANSWERS[@]}" misuse
verdict T1 "a shell the image does not have" "refused as no_shell" "something else" \
  is_refused failed.no_shell "$own" bash
verdict T1 "the shells after that" "none is left" "one is left" eventually 20 has_no_shell
verdict T1 "a panel that leaves a shell deaf to the hangup" "it leaves" "it cannot" \
  ends left "$own" sh "${DEAF[@]}" "${ANSWERS[@]}" run "$sees_the_shell" leave
verdict T1 "the shell the panel left" "it is gone" "it still runs" eventually 20 has_no_shell
verdict T1 "a container that stops under a terminal" "the terminal says so" "it does not" \
  ends stopped "$own" sh "${ANSWERS[@]}" run "$engine restart -t 1 $own"
eventually 60 is_up "$own"
verdict T1 "the journal of the agent" "it names the operation and not what was typed" \
  "it holds what was typed, or nothing" is_not_in_the_journal

run=$(started_at)
verdict T2 "a restart of $SERVICE under a terminal" "the terminal goes on" "it breaks off" \
  ends left "$own" sh "${ANSWERS[@]}" run "systemctl restart $SERVICE" "${ANSWERS_AGAIN[@]}" leave
verdict T2 "the shell after that" "it is gone with the panel" "it still runs" \
  eventually 20 has_no_shell
verdict T2 "the container after that" "it was not restarted" "it was restarted, or is down" \
  is_the_same_run
verdict T2 "a restart of $AGENT under a terminal deaf to the hangup" "the terminal breaks off" \
  "it does not" \
  ends gone "$own" sh "${DEAF[@]}" "${ANSWERS[@]}" run "systemctl restart $AGENT"
verdict T2 "the shell after that" "it is gone" "it still runs" eventually 20 has_no_shell
verdict T2 "the container after that" "it was not restarted" "it was restarted, or is down" \
  is_the_same_run
verdict T2 "the agent after that" "it opens a terminal" "it does not" \
  eventually 30 ends "exited 0" "$own" sh say exit
verdict T2 "a kill of $AGENT under a terminal" "the terminal breaks off" "it does not" \
  ends gone "$own" sh "${ANSWERS[@]}" run "systemctl kill --signal=KILL $AGENT"
left=
verdict T2 "the shell after that" "it stays, as the design says" \
  "it is gone: the engine ends it now, so the design has to say so" stays
restart_own
verdict T2 "that shell after a stop of the container" "it is gone" "it still runs" \
  eventually 10 left_is_gone
verdict T2 "the agent after that" "it opens a terminal" "it does not" \
  eventually 30 ends "exited 0" "$own" sh say exit

run_fact "$engine" run --detach --name terminal-socket --network none \
  --volume "$engine_socket:/run/engine.sock" "$IMG_ALPINE" sleep 9000
verdict C2e "a terminal in a container with the socket of the engine" "refused" \
  "it opens, or the refusal is another" is_refused denied.violator "$(id_of terminal-socket)" sh
run_fact "$engine" run --detach --name terminal-violator --privileged --network none \
  "$IMG_ALPINE" sleep 9000
verdict C2e "a terminal in a privileged container" "refused" \
  "it opens, or the refusal is another" is_refused denied.violator "$(id_of terminal-violator)" sh
if [ "$engine" = podman ]; then
  run_fact podman run --detach --name terminal-foreign --network none "$IMG_ALPINE" sleep 9000
  verdict C2f "a terminal in a foreign container without separate numbers" "refused" \
    "it opens, or the refusal is another" \
    is_refused denied.shared_ids "$(id_of terminal-foreign)" sh
fi
