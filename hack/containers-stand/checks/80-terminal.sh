#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh

usage() {
  cat <<EOT
usage: checks/80-terminal.sh <podman|podman-bind|docker>

Runs inside the throwaway machine as root after "reboot.sh before", which leaves there the
keel binary, its policy and the containers made through Keel. It starts the agent of the
panel on a socket of its own with root as the admitted account, and opens terminals through
containers.terminal with terminal.py, which speaks the protocol of the panel.
EOT
}

engine=${1:-}
engine=${engine%-bind}
case "$engine" in
  podman|docker) ;;
  *) usage >&2; exit 2 ;;
esac

KEEL=/opt/keel/bin/current
POLICY=/etc/keel/agent.yaml
SOCKET=/run/stand/agent.sock
AGENT_LOG=$PWD/out/logs/terminal-agent.log
TYPED=typed-$RANDOM-$RANDOM
ANSWERS=(say 'expr 600 \* 71' see 42600)
agent=

start_agent() {
  rm -f "$SOCKET"
  "$KEEL" privileged --socket "$SOCKET" --policy "$POLICY" --user root \
    </dev/null >>"$AGENT_LOG" 2>&1 &
  agent=$!
  eventually 30 test -S "$SOCKET"
}

cleanup() {
  [ -z "$agent" ] || kill -KILL "$agent" 2>/dev/null || true
  "$engine" rm --force terminal-violator terminal-foreign >>"$STAND_LOG" 2>&1 || true
}
trap cleanup EXIT

id_of() { "$engine" inspect "$1" | jq -r '.[0].Id'; }
has_stopped() { ! kill -0 "$agent" 2>/dev/null; }
is_up() { [ "$("$engine" inspect --format '{{.State.Running}}' "$1")" = true ]; }
restart_own() { run_fact "$engine" restart -t 1 "$own" && eventually 60 is_up "$own"; }

ends() {
  local expected=$1 container=$2 heard
  shift 2
  heard=$(python3 -I terminal.py "$SOCKET" "$container" "$@") || return 1
  log "the terminal: $heard"
  [ "$heard" = "$expected" ]
}

has_no_shell() {
  local processes
  processes=$("$engine" exec "$own" ps -o args) || return 1
  ! grep -q '/bin/sh$' <<<"$processes"
}

is_not_in_the_journal() {
  grep -qF 'containers.terminal' "$AGENT_LOG" && ! grep -qF "$TYPED" "$AGENT_LOG"
}

mkdir -p "$(dirname "$SOCKET")" out/logs
name=$("$engine" ps --format '{{.Names}}' | grep '^asking-')
own=$(id_of "$name")
sees_the_shell="$engine exec $own ps -o args | grep -q '/bin/sh\$'"
start_agent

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
  ends "refused containers.failed.no_shell" "$own" bash
verdict T1 "the shells after that" "none is left" "one is left" eventually 20 has_no_shell
verdict T1 "a panel that leaves a shell deaf to the hangup" "it leaves" "it cannot" \
  ends left "$own" sh say "trap '' HUP" "${ANSWERS[@]}" run "$sees_the_shell" leave
verdict T1 "the shell the panel left" "it is gone" "it still runs" eventually 20 has_no_shell
verdict T1 "a container that stops under a terminal" "the terminal says so" "it does not" \
  ends stopped "$own" sh "${ANSWERS[@]}" run "$engine restart -t 1 $own"
eventually 60 is_up "$own"
verdict T1 "the journal of the agent" "it names the operation and not what was typed" \
  "it holds what was typed, or nothing" is_not_in_the_journal

verdict T1 "an agent that is told to stop" "the terminal breaks off" "it does not" \
  ends gone "$own" sh "${ANSWERS[@]}" run "kill -TERM $agent"
verdict T1 "the shell of an agent that was told to stop" "it is gone" "it still runs" \
  eventually 20 has_no_shell
verdict T1 "the agent that was told to stop" "it has stopped" "it still runs" \
  eventually 20 has_stopped
start_agent
verdict T1 "an agent that is killed" "the terminal breaks off" "it does not" \
  ends gone "$own" sh "${ANSWERS[@]}" run "kill -KILL $agent"
if eventually 10 has_no_shell; then
  note T1 "the shell of an agent that was killed" "$engine has ended it"
else
  note T1 "the shell of an agent that was killed" "it runs until the container stops"
  restart_own
fi
start_agent

run_fact "$engine" run --detach --name terminal-violator --privileged --network none \
  "$IMG_ALPINE" sleep 9000
verdict C2e "a terminal in a violator" "refused" "it opens, or the refusal is another" \
  ends "refused containers.denied.violator" "$(id_of terminal-violator)" sh
if [ "$engine" = podman ]; then
  run_fact podman run --detach --name terminal-foreign --network none "$IMG_ALPINE" sleep 9000
  verdict C2f "a terminal in a foreign container without separate numbers" "refused" \
    "it opens, or the refusal is another" \
    ends "refused containers.denied.shared_ids" "$(id_of terminal-foreign)" sh
fi
