#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh
# shellcheck source=hack/containers-stand/two.sh
. ../containers-stand/two.sh

PANEL_MEM=3072
NODE_MEM=3072
CHANNEL_PORT=${STAND_CHANNEL_PORT:-18090}
CHANNEL_URL=http://10.0.2.2:$CHANNEL_PORT/
REHEARSAL=(--channel-url "$CHANNEL_URL" --insecure-rehearsal-channel --release-key /root/stand/release.pub)
KEEL=/opt/keel/bin/current
CLUSTER_PORT=1501
WEB_PORT=8088
NAME=node
CONTAINER=web
NAMED="^$CONTAINER(-|\$)"
RELEASE=${STAND_RELEASE:-}
INSTALL_WAIT=900

ORDER=(P1 P2 P3 A1 A2 A3 B1 B2 B3 B4 C1 C2 D1 D2 D3 D4 D5 D6 D7 D8 D9 D10
  E1 E2 E3 E4 E5 E6 F1 F2 F3 F4 F5 F6 F7 F8 G1 G2 G3 G4 G5 G6 G7 G8 H1 H2 H3 H4 H5
  J1 J2 J3 J4 J5 J6 J7
  I1 I14 I2 I3 I4 I5 I6 I7 I8 I9 I10 I11 I12 I13 K1)

declare -A WHAT=(
  [P1]="SSH of panel ready"
  [P2]="SSH of node ready"
  [P3]="both machines prepared for the stand"
  [A1]="panel of V4 installed from the rehearsal channel"
  [A2]="container engine on the server of the panel"
  [A3]="port $CLUSTER_PORT of the panel before any invitation"
  [B1]="a new server in the panel"
  [B2]="the command of the panel"
  [B3]="the one-time key and the command"
  [B4]="port $CLUSTER_PORT of the panel with an invitation"
  [C1]="installation of the node with a wrong --ca"
  [C2]="the panel after that attempt"
  [D1]="the same installation with the right --ca"
  [D2]="fingerprint of the key of the node"
  [D3]="before the approval"
  [D4]="approval with another fingerprint"
  [D5]="approval with the fingerprint of the node"
  [D6]="installer on the node"
  [D7]="keel agent status on the node"
  [D8]="keel agent check --stage running on the node"
  [D9]="the node in cluster.node.list"
  [D10]="the server of containers"
  [E1]="a container with a port created on the node from the panel"
  [E2]="the engine of the node"
  [E3]="the engine of the panel"
  [E4]="the published port asked from the node"
  [E5]="the published port asked from the panel"
  [E6]="the list of containers of the panel"
  [F1]="reboot of the node"
  [F2]="link after the reboot of the node"
  [F3]="container after the reboot of the node"
  [F4]="restart from the panel after the reboot of the node"
  [F5]="reboot of the panel"
  [F6]="connection of the node after the reboot of the panel"
  [F7]="restart from the panel after its own reboot"
  [F8]="container through the reboot of the panel"
  [G1]="update of the node from V1 to V2"
  [G2]="versions of the node after the update"
  [G3]="processes of the node after the update"
  [G4]="configuration and number of the node after the update"
  [G5]="container through the update"
  [G6]="link and action of the panel after the update"
  [G7]="the same command once more"
  [G8]="--version V1 on a node of V2"
  [H1]="update of the node to V3, which does not start"
  [H2]="versions of the node after V3"
  [H3]="processes of the node after V3"
  [H4]="link and agent of the node after V3"
  [H5]="container through V3"
  [J1]="update of the node from V2 to V4"
  [J2]="current and previous of the node after V4"
  [J3]="versions the node keeps after V4"
  [J4]="processes of the node after V4"
  [J5]="link and agent of the node after V4"
  [J6]="container through the update to V4"
  [J7]="the command of V4 once more"
  [I1]="keel agent check --stage empty while a container is there"
  [I14]="uninstall.sh --purge while a container is there"
  [I2]="what the panel says the node keeps"
  [I3]="removal of the container from the panel"
  [I4]="keel agent check --stage empty without the container"
  [I5]="containers.server.delete"
  [I6]="uninstall.sh --purge on the node"
  [I7]="directories of keel on the node"
  [I8]="units of keel on the node"
  [I9]="account keel on the node"
  [I10]="processes and sockets of keel on the node"
  [I11]="removal of the node from the panel"
  [I12]="keel doctor on the panel"
  [I13]="the server in the list of containers after the removal of the node"
  [K1]="the one-time key in the logs"
)

usage() {
  cat <<EOF
usage: hack/node-stand/run.sh [--fetch]

Connects a second server to a panel on two clean Debian 13 machines inside QEMU with KVM
and drives both from here over SSH. Their second cards are joined: the panel is
$PANEL_ADDRESS, the node is $NODE_ADDRESS.

The panel is installed with the product containers from the rehearsal channel of
\$STAND_RELEASE, made by release.sh, which this serves on 127.0.0.1:$CHANNEL_PORT. A new
server is invited through keel ctl, and its command is run on the other machine: with a
wrong --ca, then as it is. The stand approves the node, makes a container on it, reboots
both machines, updates the node, updates it to a release that does not start, updates it once
more, and removes the node again. Every promise on the way is a numbered check; one that the run did not
reach fails.

--fetch only downloads and verifies the image.

Output goes to \$STAND_OUT (default a temporary directory): results.md for the step
summary, logs/ for the artifact.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  ''|--fetch) ;;
  *) usage >&2; exit 2 ;;
esac

if [ "${1:-}" = --fetch ]; then
  fetch_image
  say "the image is cached under $CACHE"
  exit 0
fi

[ -f "$RELEASE/versions.env" ] || die "\$STAND_RELEASE has no versions.env; make it with release.sh"
# shellcheck disable=SC1091
. "$RELEASE/versions.env"
require jq python3 curl || die "jq, python3 and curl are needed"
require_virtualisation
fetch_image

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
STAND_LOG=$OUT/logs/run.log
STAND_SEEN=$WORK/seen
STAND_FAILS=0
CHANNEL=
INVITE_KEY=
COMMAND_ARGS=
SERVER=
NODE_ID=
TASK=
TOLD=
STATUS=
EMPTY_CODE=
EMPTY_TOLD=
DOCTOR=
UNREAD=
mkdir -p "$OUT/logs"
: >"$OUT/results.txt"
: >"$STAND_SEEN"
: >"$WORK/leaked"

record() { "$@" | tee -a "$OUT/results.txt"; }
passed() { record ok "$1" "${WHAT[$1]}" "$2"; }
broke() { record fail "$1" "${WHAT[$1]}" "$2"; }
measured() { record note "$1" "${WHAT[$1]}" "$2"; }

check() {
  local number=$1 hold=$2 broken=$3
  shift 3
  if "$@" >>"$STAND_LOG" 2>&1; then
    passed "$number" "$hold"
  else
    if declare -F "$broken" >/dev/null; then
      broken=$("$broken")
    fi
    broke "$number" "$broken"
    return 1
  fi
}

flat() { tr '\n|' '  ' | cut -c1-400; }

scrub() {
  local file
  for file in "$@"; do
    [ -f "$file" ] || continue
    if [ -n "$INVITE_KEY" ] && grep -qF -f "$WORK/invite-key" "$file"; then
      printf '%s\n' "${file#"$OUT/"}" >>"$WORK/leaked"
    fi
    sed -i -E \
      -e 's/NODE(-[0-9A-Za-z]{2,}){4}/NODE-redacted/g' \
      -e 's/kok_[0-9a-f]{64}/kok_redacted/g' "$file"
    [ -z "$INVITE_KEY" ] || sed -i "s|$INVITE_KEY|redacted|g" "$file"
  done
}

on() {
  local machine=$1
  shift
  "$machine" "$@" </dev/null 2>>"$STAND_LOG"
}

ctl() {
  local quoted
  printf -v quoted ' %q' "$@"
  on panel "cd /var/lib/keel && runuser -u keel -- $KEEL ctl$quoted --out json 2>/root/stand/ctl.err
    code=\$?
    if [ \$code = 0 ]; then cat /root/stand/ctl.err >&2; else cat /root/stand/ctl.err; fi
    exit \$code"
}

launch() {
  local machine=$1 name=$2 quoted
  shift 2
  printf -v quoted ' %q' "$@"
  log "$machine: $name:$quoted"
  on "$machine" "rm -f /root/stand/$name.status; setsid /root/stand/detached.sh $name$quoted >/dev/null 2>&1 </dev/null &"
}

has_ended() { on "$1" "test -s /root/stand/$2.status"; }

finished() {
  local machine=$1 name=$2
  STATUS="no end within ${INSTALL_WAIT}s"
  if eventually "$INSTALL_WAIT" has_ended "$machine" "$name"; then
    STATUS=$(on "$machine" "cat /root/stand/$name.status") || STATUS=unread
  fi
  on "$machine" "cat /root/stand/$name.log" >"$OUT/logs/$machine-$name.log" || log "no log of $name on $machine"
  scrub "$OUT/logs/$machine-$name.log" "$STAND_LOG"
  say "---- $machine: $name ended with $STATUS ----"
}

run_on() {
  launch "$@" || log "could not start $2 on $1"
  finished "$1" "$2"
}

said() { grep -qF -- "$3" "$OUT/logs/$1-$2.log"; }
last_words() { grep -v '^[[:space:]]*$' "$OUT/logs/$1-$2.log" | tail -n 3 | flat; }

node_args() {
  local version=$1 authority=$2 place
  read -ra NODE_ARGS <<<"$COMMAND_ARGS"
  for ((place = 0; place + 1 < ${#NODE_ARGS[@]}; place++)); do
    case ${NODE_ARGS[place]} in
      --version) NODE_ARGS[place + 1]=$version ;;
      --ca) [ -z "$authority" ] || NODE_ARGS[place + 1]=$authority ;;
    esac
  done
}

accepted() {
  local answer
  answer=$(ctl "$@") || true
  log "$1: $answer"
  TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
  [ -n "$TASK" ]
}
task_is_over() {
  TOLD=$(ctl task.get "id=$TASK") || return 1
  case $(jq -r '.data.state' <<<"$TOLD") in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
task_is_done() {
  TOLD=""
  eventually 600 task_is_over || true
  log "task.get: $TOLD"
  [ "$(jq -r '.data.state' <<<"$TOLD")" = "done" ]
}
acts() {
  TOLD=
  eventually 180 accepted "$@" && task_is_done
}

panel_ready() { on panel 'curl -ksf -o /dev/null --max-time 5 https://127.0.0.1:1500/readyz'; }
cluster_answers() { ctl cluster.node.list | jq -e '.ok == true'; }
knocks() { on node "timeout 5 bash -c 'exec 3<>/dev/tcp/$PANEL_ADDRESS/$1'"; }
panel_listens() {
  local found
  found=$(on panel "ss -Hltn 'sport = :$1'") || return 2
  [ -n "$found" ]
}

card() { ctl cluster.node.get "id=$NODE_ID" | jq -e ".ok == true and (.data | $1)"; }
node_row() { ctl cluster.node.list | jq -ce --arg id "$NODE_ID" '.data.data[] | select(.id == $id)'; }
node_is_active() { node_row | jq -e '.state == "active" and .doubt == null'; }
server_state() {
  ctl containers.server.list \
    | jq -er --arg id "$SERVER" 'if .ok then ([.data.data[] | select(.id == $id) | .state][0] // "gone") else empty end'
}
server_is() { [ "$(server_state)" = "$1" ]; }
server_is_there_and_not_connected() {
  local state
  state=$(server_state) || return 1
  log "containers.server.list: $state"
  [ "$state" != gone ] && [ "$state" != connected ]
}

agent_status() { on node "$KEEL agent status"; }
link_is_up() {
  local told
  told=$(agent_status) || return 1
  grep -q '^agent: answers on ' <<<"$told" && grep -q '^link: connected since ' <<<"$told" \
    && ! grep -q 'the agent that answers is' <<<"$told"
}
panel_has_link() {
  local found
  found=$(on panel "ss -Htn state established '( sport = :$CLUSTER_PORT )'") || return 1
  grep -qF "$NODE_ADDRESS" <<<"$found"
}
units_are_up() { on node 'systemctl is-active keel-privileged.service keel-link.service'; }
is_linked() { units_are_up && link_is_up && panel_has_link; }
is_running_check() { on node "$KEEL agent check --stage running"; }

why_not_linked() { printf 'no: %s' "$(agent_status | flat)"; }
why_not_active() { printf 'it is %s' "$(node_row | flat)"; }
why_not_connected() { printf 'it is %s' "$(server_state || echo unread)"; }
why_not_listed() { printf 'not listed as running: %s' "$(container_row | flat)"; }

names_on() {
  local found
  found=$(on "$1" "podman ps $2 --format '{{.Names}}'") || return 2
  grep -E "$NAMED" <<<"$found" || true
}
runs_on_node() {
  local found
  found=$(names_on node '') || return 1
  [ -n "$found" ]
}
gone_from() {
  local found
  found=$(names_on "$1" --all) || return 1
  [ -z "$found" ]
}
name_on_node() {
  local found
  found=$(names_on node '') || return 1
  [ -n "$found" ] || return 1
  head -n 1 <<<"$found"
}
published_at() {
  local name
  name=$(name_on_node) || return 1
  on node "podman port $(printf '%q' "$name")"
}
is_published_on_loopback() {
  local found
  found=$(published_at) || return 1
  [[ $found == *"-> 127.0.0.1:$WEB_PORT" ]]
}
started_at() {
  local name
  name=$(name_on_node) || return 1
  on node "podman inspect --format '{{.State.StartedAt}}' $(printf '%q' "$name")"
}
is_the_same_run() {
  local now
  now=$(started_at) || return 1
  log "started: before $1, now $now"
  [ -n "$1" ] && [ "$now" = "$1" ]
}
serves() {
  local page
  page=$(on "$1" "curl -fsS --max-time 5 http://$2:$WEB_PORT/") || return 1
  [[ $page == *"Welcome to nginx"* ]]
}
answers_on_node() { serves node 127.0.0.1; }
runs_and_answers() { runs_on_node && answers_on_node; }
runs_untouched() { is_the_same_run "$1" && answers_on_node; }

container_row() {
  ctl containers.container.list \
    | jq -ce --arg name "$CONTAINER" --arg server "$SERVER" \
      '.data.data[] | select(.name == $name and .serverId == $server)'
}
container_id() { container_row | jq -r '.id'; }
is_listed_running() { container_row | jq -e '.status == "running"'; }
is_unlisted() {
  ctl containers.container.list \
    | jq -e --arg name "$CONTAINER" --arg server "$SERVER" \
      '.ok == true and ([.data.data[] | select(.name == $name and .serverId == $server)] | length == 0)'
}

restarts_from_panel() {
  local before after id
  before=$(started_at) || return 1
  id=$(container_id) || return 1
  acts containers.container.restart "id=$id" \
    && eventually 60 answers_on_node \
    && after=$(started_at) \
    && [ "$after" != "$before" ]
}
restarts_once_connected() { eventually 200 server_is connected && restarts_from_panel; }
why_not_restarted() { printf 'the restart did not go through, the server is %s' "$(server_state || echo unread)"; }

unit_pid() { on node "systemctl show -p MainPID --value $1.service"; }
runs_binary_of() {
  local version=$1 unit pid exe
  for unit in keel-privileged keel-link; do
    pid=$(unit_pid "$unit") || return 1
    [[ $pid =~ ^[1-9][0-9]*$ ]] || return 1
    exe=$(on node "readlink /proc/$pid/exe") || return 1
    log "$unit.service: MainPID $pid runs $exe"
    [ "$exe" = "/opt/keel/versions/$version/keel" ] || return 1
  done
}
restarted_on() {
  local version=$1 earlier=$2 now
  [[ $earlier =~ ^[1-9][0-9]*$ ]] || return 1
  runs_binary_of "$version" || return 1
  now=$(unit_pid keel-link) || return 1
  [ "$now" != "$earlier" ]
}
# shellcheck disable=SC2016
why_units() {
  on node 'for unit in keel-privileged keel-link; do
    pid=$(systemctl show -p MainPID --value $unit.service)
    echo "$unit: MainPID $pid runs $(readlink /proc/$pid/exe)"
  done' | flat
}
version_dirs() {
  local found
  found=$(on node 'ls -A /opt/keel/versions') || return 1
  LC_ALL=C sort <<<"$found" | tr '\n' ' '
}
versions_size() { on node 'du -sh /opt/keel/versions' | cut -f1; }

linked_to() {
  local found
  found=$(on node "readlink /opt/keel/bin/$1") || return 1
  [ "$found" = "/opt/keel/versions/$2/keel" ]
}
links_are() { linked_to current "$1" && linked_to previous "$2"; }
versions_told() { on node 'readlink /opt/keel/bin/current /opt/keel/bin/previous' | flat; }
kept_files() { on node 'sha256sum /etc/keel/node.yaml /etc/keel/agent.yaml'; }
identity_number() {
  on node "python3 -c 'import json; print(json.load(open(\"/var/lib/keel-link/identity.json\"))[\"node\"])'"
}

boot_both() {
  local waiter_panel waiter_node up=0
  make_key
  start_machine panel "$PANEL_PORT" "$PANEL_MEM" "listen=127.0.0.1:$WIRE_PORT" \
    "$PANEL_OUTER_MAC" "$PANEL_WIRE_MAC" "$PANEL_ADDRESS"
  eventually 30 wire_listens || say "QEMU of panel does not listen on 127.0.0.1:$WIRE_PORT"
  start_machine node "$NODE_PORT" "$NODE_MEM" "connect=127.0.0.1:$WIRE_PORT" \
    "$NODE_OUTER_MAC" "$NODE_WIRE_MAC" "$NODE_ADDRESS"
  await_machine panel "$PANEL_PORT" &
  waiter_panel=$!
  await_machine node "$NODE_PORT" &
  waiter_node=$!
  wait "$waiter_panel" "$waiter_node"
  report_ready panel P1 || up=1
  report_ready node P2 || up=1
  return "$up"
}

detached_script() {
  cat <<'END'
#!/bin/bash
name=$1
shift
"$@" >"/root/stand/$name.log" 2>&1 </dev/null
echo $? >"/root/stand/$name.status"
END
}

prepare_machine() {
  on "$1" 'cloud-init status --wait; mkdir -p /root/stand /var/log/journal
    systemd-tmpfiles --create --prefix /var/log/journal && journalctl --flush' >>"$STAND_LOG" \
    || log "cloud-init of $1 did not end cleanly"
  detached_script | "$1" 'cat >/root/stand/detached.sh && chmod 0755 /root/stand/detached.sh' \
    && tar -C ../../deploy -cf - install.sh | "$1" 'tar -C /root/stand -xf -' \
    && "$1" 'cat >/root/stand/release.pub' <"$RELEASE/keys/release.pub"
}

prepare_both() {
  if prepare_machine panel >>"$STAND_LOG" 2>&1 && prepare_machine node >>"$STAND_LOG" 2>&1; then
    passed P3 "install.sh of this tree and the rehearsal key are on both"
  else
    broke P3 "the files did not reach a machine"
    return 1
  fi
}

phase_panel() {
  run_on panel install bash /root/stand/install.sh --product containers --version "$V4" \
    "${REHEARSAL[@]}" --yes
  if [ "$STATUS" = 0 ] && [ "$(on panel "$KEEL --version")" = "keel $V4" ]; then
    passed A1 "install.sh ended with 0, keel --version says keel $V4"
  else
    broke A1 "install.sh ended with $STATUS: $(last_words panel install)"
    return 1
  fi

  run_on panel setup "$KEEL" containers setup
  if [ "$STATUS" = 0 ] && on panel 'podman ps --all' >>"$STAND_LOG"; then
    passed A2 "keel containers setup ended with 0 and podman of the panel answers"
  else
    broke A2 "keel containers setup ended with $STATUS: $(last_words panel setup)"
  fi

  if ! on panel "! grep -q '^cluster:' /etc/keel/config.yaml \
    && printf '\\ncluster:\\n  listen: \"[::]:$CLUSTER_PORT\"\\n  address: \"$PANEL_ADDRESS:$CLUSTER_PORT\"\\n' >>/etc/keel/config.yaml \
    && systemctl restart keel.service" >>"$STAND_LOG" \
    || ! eventually 120 panel_ready || ! eventually 60 cluster_answers >>"$STAND_LOG"; then
    broke A3 "the panel did not come back with the section cluster in config.yaml"
    return 1
  fi
  local listens=0
  panel_listens "$CLUSTER_PORT" || listens=$?
  if [ "$listens" = 1 ] && knocks 1500 && ! knocks "$CLUSTER_PORT"; then
    passed A3 "nothing listens there, the node reaches 1500 of the panel and not $CLUSTER_PORT"
  else
    broke A3 "ss on the panel said $listens (1 is closed), or the node reaches it, or it reaches no port of the panel"
  fi
}

phase_invite() {
  local answer command authority told
  answer=$(ctl containers.server.create "name=$NAME") || true
  SERVER=$(jq -r '.data.id // empty' <<<"$answer")
  NODE_ID=$(jq -r '.data.node // empty' <<<"$answer")
  INVITE_KEY=$(jq -r '.data.key // empty' <<<"$answer")
  command=$(jq -r '.data.command // empty' <<<"$answer")
  [ -z "$INVITE_KEY" ] || printf '%s\n' "$INVITE_KEY" >"$WORK/invite-key"
  told=$(jq -c 'del(.data.key)' <<<"$answer" 2>/dev/null || echo unreadable)
  log "containers.server.create: ${told//"$INVITE_KEY"/<key>}"
  if [ -n "$SERVER" ] && [ -n "$NODE_ID" ] && [ -n "$INVITE_KEY" ] && [ -n "$command" ]; then
    passed B1 "server $SERVER on node $NODE_ID, with a key and a command"
  else
    broke B1 "refused: $(jq -c '.error' <<<"$answer" 2>/dev/null | flat)"
    return 1
  fi

  authority=$(grep -oE -- '--ca sha256:[0-9a-f]{64}( |$)' <<<"$command" || true)
  if [[ $command == "curl -fsSL "*" | bash -s -- "* ]] && [ -n "$authority" ] \
    && [[ " ${command#*| bash -s -- } " == *" --node --product containers --version $V4 --panel $PANEL_ADDRESS:$CLUSTER_PORT --ca "* ]]; then
    passed B2 "$(flat <<<"${command//"$INVITE_KEY"/<key>}")"
  else
    broke B2 "not as expected: $(flat <<<"${command//"$INVITE_KEY"/<key>}")"
    return 1
  fi
  COMMAND_ARGS=${command#*| bash -s -- }
  if [[ $command != *"$INVITE_KEY"* && $command != *--key* && $command != *NODE-* ]]; then
    passed B3 "the command carries no key"
  else
    broke B3 "the command carries the key"
  fi
  check B4 "the node reaches it now" "the node does not reach it" eventually 30 knocks "$CLUSTER_PORT" || true
  printf '%s\n' "$INVITE_KEY" | node 'umask 077; cat >/root/stand/key' 2>>"$STAND_LOG" \
    || log "the key did not reach the node"
}

join_node() {
  local name=$1 authority=$2
  node_args "$V1" "$authority"
  launch node "$name" bash /root/stand/install.sh "${NODE_ARGS[@]}" "${REHEARSAL[@]}" \
    --key-file /root/stand/key --yes || log "could not start $name on the node"
}

nobody_waits() {
  card '.waits != true and .state != "active" and .state != "pending"' && server_is_there_and_not_connected
}

phase_wrong_ca() {
  local authority last
  authority=$(grep -oE 'sha256:[0-9a-f]{64}' <<<"$COMMAND_ARGS")
  last=${authority: -1}
  if [ "$last" = 0 ]; then last=1; else last=0; fi
  join_node wrong-ca "${authority%?}$last"
  finished node wrong-ca
  if [[ $STATUS =~ ^[0-9]+$ ]] && [ "$STATUS" != 0 ] \
    && said node wrong-ca "enrolling this server at the panel" \
    && said node wrong-ca "is not the panel" \
    && said node wrong-ca "this server is not enrolled" \
    && ! said node wrong-ca "fingerprint of its key"; then
    passed C1 "ended with $STATUS at keel agent enroll: $(grep -m1 '^error: ' "$OUT/logs/node-wrong-ca.log" | flat)"
  else
    broke C1 "ended with $STATUS: $(last_words node wrong-ca)"
  fi
  check C2 "no server waits there" "the node waits, or is past waiting" nobody_waits || true
}

join_shows_fingerprint_or_ended() {
  on node "grep -q 'fingerprint of its key' /root/stand/join.log || test -s /root/stand/join.status"
}

approve_answer() {
  ctl containers.server.approve "id=$SERVER" "fingerprint=sha256:$1"
}

phase_join() {
  local shown kept other answer
  join_node join ''
  if ! eventually "$INSTALL_WAIT" join_shows_fingerprint_or_ended \
    || ! shown=$(on node "grep -A 2 'fingerprint of its key' /root/stand/join.log") \
    || ! shown=$(grep -oE 'sha256:[0-9a-f]{64}' <<<"$shown") \
    || ! eventually 60 card '.waits == true and .state == "pending"' >>"$STAND_LOG"; then
    INSTALL_WAIT=30 finished node join
    broke D1 "the node did not come to wait (status $STATUS): $(last_words node join)"
    return 1
  fi
  if on node "grep -qF 'an unfinished installation of this node was found' /root/stand/join.log" >>"$STAND_LOG"; then
    passed D1 "the installer found the unfinished installation and waits; the panel shows the server waiting"
  else
    broke D1 "the server waits, but the installer did not say that it found the unfinished installation"
  fi
  shown=${shown#sha256:}
  kept=$(ctl cluster.node.get "id=$NODE_ID" | jq -r '.data.request.fingerprint // empty') || true
  if [ "${kept#sha256:}" = "$shown" ]; then
    passed D2 "the panel shows sha256:$shown, as the node printed"
  else
    broke D2 "the node printed $shown, the panel shows ${kept:-nothing}"
  fi
  if on node 'test ! -e /var/lib/keel-link/identity.json && test -e /var/lib/keel-link/identity.pending.json \
    && test ! -s /root/stand/join.status' >>"$STAND_LOG" \
    && server_is_there_and_not_connected >>"$STAND_LOG"; then
    passed D3 "no identity.json on the node, the installer still runs, the server is $(server_state) in the panel"
  else
    broke D3 "the node has an identity already, the installer ended, or the server is $(server_state || echo unread)"
  fi

  if [ "${shown: -1}" = 0 ]; then other=${shown%?}1; else other=${shown%?}0; fi
  answer=$(approve_answer "$other") || true
  log "containers.server.approve with another fingerprint: $answer"
  if jq -e '.ok == false and .error.code == "conflict" and .error.key == "cluster.node.error.fingerprint"' <<<"$answer" >/dev/null \
    && card '.waits == true and .state == "pending"' >>"$STAND_LOG"; then
    passed D4 "conflict cluster.node.error.fingerprint, and the server still waits"
  else
    broke D4 "answered $(jq -c '{ok, error}' <<<"$answer" 2>/dev/null | flat)"
  fi
  answer=$(approve_answer "$shown") || true
  log "containers.server.approve: $answer"
  check D5 "approved" "refused: $(jq -c '.error' <<<"$answer" 2>/dev/null | flat)" \
    jq -e '.ok == true' <<<"$answer" || true

  finished node join
  if [ "$STATUS" = 0 ]; then
    passed D6 "ended with 0"
  else
    broke D6 "ended with $STATUS: $(last_words node join)"
    return 1
  fi
  check D7 "the agent answers, the link is connected, the panel holds the connection" \
    why_not_linked eventually 60 is_linked || true
  check D8 "exits 0" "does not exit 0, see run.log" eventually 120 is_running_check || true
  check D9 "active, without doubt" why_not_active eventually 60 node_is_active || true
  check D10 "connected" why_not_connected eventually 200 server_is connected || true
}

podman_on_node() {
  local quoted
  printf -v quoted ' %q' "$@"
  on node "podman$quoted"
}

phase_container() {
  local bound runs=0 answers=0
  if ! pull "$IMG_NGINX" podman_on_node; then
    broke E1 "the image was not pulled on the node: $IMG_NGINX, three attempts, see run.log"
    return 0
  fi
  if acts containers.container.create "image=$IMG_NGINX" "name=$CONTAINER" "server=$SERVER" \
    port=80 "serverPort=$WEB_PORT"; then
    passed E1 "containers.container.create for the server of the node, the task is done"
  else
    broke E1 "no task, or it did not end well, see run.log: $(jq -c '.data.error' <<<"$TOLD" 2>/dev/null | flat)"
  fi
  if check E2 "podman of the node runs it" "podman of the node does not run it" \
    eventually 60 runs_on_node; then
    runs=1
  fi
  if [ "$runs" = 1 ]; then
    check E3 "podman of the panel has no such container" "podman of the panel has it, or does not answer" \
      gone_from panel || true
  else
    broke E3 "nothing to compare with: podman of the node does not run it"
  fi
  eventually 60 answers_on_node >>"$STAND_LOG" 2>&1 || true
  bound=$(published_at | flat) || bound=unknown
  if is_published_on_loopback >>"$STAND_LOG" 2>&1 && answers_on_node >>"$STAND_LOG" 2>&1; then
    answers=1
    passed E4 "nginx answers on 127.0.0.1:$WEB_PORT of the node; podman port: $bound"
  else
    broke E4 "no answer on 127.0.0.1:$WEB_PORT of the node, or it is published elsewhere; podman port: $bound"
  fi
  if [ "$answers" != 1 ]; then
    broke E5 "nothing to compare with: the port does not answer on the node itself"
  elif on panel "timeout 5 bash -c 'exec 3<>/dev/tcp/$NODE_ADDRESS/22'" >>"$STAND_LOG" \
    && ! serves panel "$NODE_ADDRESS"; then
    passed E5 "closed on $NODE_ADDRESS:$WEB_PORT, while the panel reaches SSH of the node there"
  else
    broke E5 "the panel gets the page on $NODE_ADDRESS:$WEB_PORT, or does not reach the node at all"
  fi
  check E6 "running on the server of the node" why_not_listed eventually 180 is_listed_running || true
}

phase_reboot_node() {
  local started
  started=$(now_ms)
  if ! reboot_machine "$NODE_PORT" 1; then
    broke F1 "not back within ${BOOT_WAIT}s"
    serial_tail "$WORK/serial-node.log"
    return 1
  fi
  passed F1 "SSH back $(since "$started") after the command"
  check F2 "connected by itself" why_not_linked eventually 120 is_linked || true
  check F3 "runs and answers" "does not" eventually 180 runs_and_answers || true
  check F4 "the panel restarted it" why_not_restarted restarts_once_connected || true
}

phase_reboot_panel() {
  local started before
  before=$(started_at) || before=
  started=$(now_ms)
  if ! reboot_machine "$PANEL_PORT" 1 || ! eventually 180 panel_ready; then
    broke F5 "not ready again"
    serial_tail "$WORK/serial-panel.log"
    return 1
  fi
  passed F5 "ready $(since "$started") after the command"
  check F6 "the node holds a connection to the new panel, with nothing done on the node" \
    why_not_linked eventually 120 is_linked || true
  check F8 "not restarted and answers" "restarted, or does not answer" runs_untouched "$before" || true
  check F7 "the panel restarted it" why_not_restarted restarts_once_connected || true
}

update_to() {
  local name=$1 version=$2
  node_args "$version" ''
  run_on node "$name" bash /root/stand/install.sh "${NODE_ARGS[@]}" "${REHEARSAL[@]}" --yes
}

phase_update() {
  local files number before link now ok=0
  files=$(kept_files) || files=
  number=$(identity_number) || number=
  before=$(started_at) || before=
  link=$(unit_pid keel-link) || link=
  update_to update "$V2"
  check G1 "ended with 0" "ended with $STATUS: $(last_words node update)" [ "$STATUS" = 0 ] || ok=1
  check G2 "current $V2, previous $V1" "they are $(versions_told)" links_are "$V2" "$V1" || ok=1
  check G3 "keel-privileged.service and keel-link.service run $V2, keel-link in a new process" \
    why_units eventually 30 restarted_on "$V2" "$link" || true
  now=$(kept_files) || now=
  if [ -n "$files" ] && [ "$now" = "$files" ] && [ "$number" = "$NODE_ID" ] \
    && [ "$(identity_number)" = "$NODE_ID" ]; then
    passed G4 "node.yaml and agent.yaml byte for byte the same, identity.json still names $NODE_ID"
  else
    broke G4 "the files differ, or the number is not $NODE_ID"
  fi
  check G5 "not restarted and answers" "restarted, or does not answer" runs_untouched "$before" || true
  if eventually 60 is_linked >>"$STAND_LOG" && restarts_from_panel >>"$STAND_LOG" 2>&1; then
    passed G6 "connected, and containers.container.restart went through"
  else
    broke G6 "no link, or the restart did not go through"
  fi
  update_to again "$V2"
  if [ "$STATUS" = 0 ] && said node again "nothing was changed" && links_are "$V2" "$V1"; then
    passed G7 "ended with 0: nothing was changed"
  else
    broke G7 "ended with $STATUS: $(last_words node again)"
  fi
  update_to older "$V1"
  if [[ $STATUS =~ ^[0-9]+$ ]] && [ "$STATUS" != 0 ] \
    && said node older "does not take a node back" && links_are "$V2" "$V1"; then
    passed G8 "refused with $STATUS, current is still $V2"
  else
    broke G8 "ended with $STATUS: $(last_words node older)"
  fi
  return "$ok"
}

phase_rollback() {
  local before link
  before=$(started_at) || before=
  link=$(unit_pid keel-link) || link=
  update_to broken "$V3"
  if [[ $STATUS =~ ^[0-9]+$ ]] && [ "$STATUS" != 0 ] \
    && said node broken "making keel $V3 the current version" \
    && said node broken "the node is back on keel $V2"; then
    passed H1 "switched to $V3, ended with $STATUS and said the node is back on $V2"
  else
    broke H1 "ended with $STATUS: $(last_words node broken)"
  fi
  check H2 "current $V2, previous $V1" "they are $(versions_told)" links_are "$V2" "$V1" || true
  check H3 "keel-privileged.service and keel-link.service run $V2 again, keel-link in a new process" \
    why_units eventually 30 restarted_on "$V2" "$link" || true
  check H4 "connected, and the agent that answers is the current one" \
    why_not_linked eventually 60 is_linked || true
  check H5 "not restarted and answers" "restarted, or does not answer" runs_untouched "$before" || true
}

phase_next_update() {
  local before link dirs size kept kept_size
  before=$(started_at) || before=
  link=$(unit_pid keel-link) || link=
  dirs=$(version_dirs) || dirs=unread
  size=$(versions_size) || size=unread
  update_to next "$V4"
  check J1 "ended with 0" "ended with $STATUS: $(last_words node next)" [ "$STATUS" = 0 ] || true
  check J2 "current $V4, previous $V2" "they are $(versions_told)" links_are "$V4" "$V2" || true
  kept=$(version_dirs) || kept=unread
  kept_size=$(versions_size) || kept_size=unread
  if [[ " $dirs" == *" $V1 "* ]] && [ "$kept" = "$V2 $V3 $V4 " ]; then
    passed J3 "exactly $V2, $V3 and $V4, $V1 is removed; $size in ${dirs% } before, $kept_size after"
  else
    broke J3 "after: $kept($kept_size); before: $dirs($size)"
  fi
  check J4 "keel-privileged.service and keel-link.service run $V4, keel-link in a new process" \
    why_units eventually 30 restarted_on "$V4" "$link" || true
  check J5 "connected, and the agent that answers is the current one" \
    why_not_linked eventually 60 is_linked || true
  check J6 "not restarted and answers" "restarted, or does not answer" runs_untouched "$before" || true
  update_to next-again "$V4"
  if [ "$STATUS" = 0 ] && said node next-again "nothing was changed" && links_are "$V4" "$V2" \
    && [ "$(version_dirs)" = "$kept" ]; then
    passed J7 "ended with 0: nothing was changed, the same directories under /opt/keel/versions"
  else
    broke J7 "ended with $STATUS, under /opt/keel/versions $(version_dirs || echo unread): $(last_words node next-again)"
  fi
}

check_empty() {
  local code=0 told
  told=$(on node "$KEEL agent check --stage empty") || code=$?
  log "agent check --stage empty: $code: $told"
  EMPTY_CODE=$code
  EMPTY_TOLD=$(flat <<<"$told")
}

removes_the_container() {
  local id
  id=$(container_id) || return 1
  acts containers.container.remove "id=$id" \
    && eventually 60 gone_from node \
    && eventually 180 is_unlisted
}

# shellcheck disable=SC2016
has_no_files() {
  on node 'for path in /opt/keel /etc/keel /var/lib/keel-link /usr/local/bin/keel; do
    if [ -e "$path" ]; then echo "$path is there"; exit 1; fi
  done'
}
# shellcheck disable=SC2016
has_no_units() {
  on node 'left=$(find /etc/systemd/system /run/systemd/system -name "keel*") || exit 1
    running=$(systemctl list-units --no-legend --state=active,activating,failed "keel*") || exit 1
    echo "$left"; echo "$running"; [ -z "$left$running" ]'
}
has_no_account() { on node '! getent passwd keel && ! getent group keel'; }
# shellcheck disable=SC2016
has_no_sockets() {
  on node 'for exe in /proc/[0-9]*/exe; do
      target=$(readlink "$exe") || continue
      case $target in /opt/keel/*) echo "$exe runs $target"; exit 1 ;; esac
    done
    open=$(ss -Hlntup; ss -Hlxp) || exit 1
    ! grep -E "keel|\(\"current\"" <<<"$open"'
}
removes_the_node() {
  ctl cluster.node.revoke "id=$NODE_ID" "name=$NAME" | jq -e '.ok == true' \
    && ctl cluster.node.remove "id=$NODE_ID" "name=$NAME" | jq -e '.ok == true' \
    && ctl cluster.node.list | jq -e --arg id "$NODE_ID" \
      '.ok == true and ([.data.data[] | select(.id == $id)] | length == 0)'
}

doctor_of_panel() {
  local told of_node
  told=$(on panel "$KEEL doctor") || true
  log "$told"
  DOCTOR=$(grep -E '^[0-9]+ ok, [0-9]+ warn, [0-9]+ fail' <<<"$told" || true)
  [ -n "$DOCTOR" ] || return 1
  of_node=$(grep -E '^fail ' <<<"$told" | grep -iE 'node|cluster' || true)
  DOCTOR="$DOCTOR; fail lines: $(grep -E '^fail ' <<<"$told" | flat)"
  [ -z "$of_node" ] && panel_ready
}

# shellcheck disable=SC2016
uninstall_as() {
  run_on node "$1" bash -c \
    'exec bash "$(dirname "$(readlink -f /opt/keel/bin/current)")/deploy/uninstall.sh" --purge --yes'
}
refuses_while_held() {
  [[ $STATUS =~ ^[0-9]+$ ]] && [ "$STATUS" != 0 ] \
    && said node uninstall-held "this node is not empty" \
    && said node uninstall-held "Nothing was changed" \
    && runs_untouched "$1" \
    && [ -n "$2" ] && [ "$(kept_files)" = "$2" ] \
    && eventually 60 is_linked
}

phase_removal() {
  local held answer with_container before files
  check_empty
  with_container=$EMPTY_CODE
  if [ "$EMPTY_CODE" = 1 ] && [[ $EMPTY_TOLD == *"containers of Keel: 1 ($CONTAINER)"* ]]; then
    passed I1 "exit 1: $EMPTY_TOLD"
  else
    broke I1 "exit $EMPTY_CODE: $EMPTY_TOLD"
  fi
  before=$(started_at) || before=
  files=$(kept_files) || files=
  uninstall_as uninstall-held
  check I14 "refused with $STATUS; the container, the files and the link of the node are as they were" \
    "ended with $STATUS: $(last_words node uninstall-held)" refuses_while_held "$before" "$files" || true
  held=$(ctl cluster.node.get "id=$NODE_ID" | jq -c '.data.held') || held=
  if jq -e 'length > 0' <<<"$held" >/dev/null 2>&1; then
    passed I2 "held: $(flat <<<"$held")"
  else
    broke I2 "held is ${held:-unread}"
  fi
  check I3 "removed: gone from podman of the node and from the list" "it was not removed" \
    removes_the_container || true
  check_empty
  if [ "$EMPTY_CODE" != 0 ]; then
    broke I4 "exit $EMPTY_CODE: $EMPTY_TOLD"
  elif [ "$with_container" = 1 ]; then
    passed I4 "exits 0, and exited 1 while the container was there"
  else
    broke I4 "exits 0, but with the container it exited $with_container, not 1"
  fi

  answer=$(ctl containers.server.delete "id=$SERVER") || true
  log "containers.server.delete: $answer"
  if jq -e '.ok == true' <<<"$answer" >/dev/null 2>&1; then
    passed I5 "the row is removed"
  elif jq -e '.error.key == "containers.server.error.only_local"' <<<"$answer" >/dev/null 2>&1; then
    measured I5 "refused with containers.server.error.only_local, as the function always is: an approved server cannot be removed from containers"
  else
    broke I5 "answered $(jq -c '.error' <<<"$answer" 2>/dev/null | flat)"
  fi

  uninstall_as uninstall
  check I6 "ended with 0" "ended with $STATUS: $(last_words node uninstall)" [ "$STATUS" = 0 ] || true
  check I7 "no /opt/keel, /etc/keel, /var/lib/keel-link, /usr/local/bin/keel" "some are left, see run.log" \
    has_no_files || true
  check I8 "no unit file of keel and no unit of keel loaded as active or failed" "some are left, see run.log" \
    has_no_units || true
  check I9 "no user and no group keel" "they are there" has_no_account || true
  check I10 "no process runs a binary of /opt/keel, no listening socket of keel or current" \
    "some are left, see run.log" has_no_sockets || true
  check I11 "revoked and removed, not in cluster.node.list" "it was not removed, see run.log" \
    removes_the_node || true
  if doctor_of_panel; then
    passed I12 "ready, no fail about the node: $DOCTOR"
  else
    broke I12 "not ready, or doctor fails about the node: $DOCTOR"
  fi
  measured I13 "its state is $(server_state || echo unread)"
}

scenario() {
  local updated=0
  phase_panel || return 0
  phase_invite || return 0
  phase_wrong_ca
  phase_join || return 0
  phase_container
  phase_reboot_node || return 0
  phase_reboot_panel || return 0
  phase_update || updated=1
  if [ "$updated" = 0 ]; then
    phase_rollback
    phase_next_update
  fi
  phase_removal
}

# shellcheck disable=SC2016
collect() {
  local name
  for name in panel node; do
    if [ -f "$WORK/serial-$name.log" ]; then
      cp "$WORK/serial-$name.log" "$OUT/logs/serial-$name.log"
      scrub "$OUT/logs/serial-$name.log"
    fi
    if [ ! -f "$WORK/ready-$name" ]; then
      UNREAD+=" $name"
      continue
    fi
    if ! "$name" 'journalctl --no-pager || exit 1; ip address; ss -lntup; nft list ruleset
      command -v podman && podman ps --all; [ ! -x /opt/keel/bin/current ] || /opt/keel/bin/current agent status; true' \
      </dev/null >"$OUT/logs/machine-$name.log" 2>&1; then
      log "the logs of $name are not whole"
      UNREAD+=" $name"
    fi
    scrub "$OUT/logs/machine-$name.log"
    if ! "$name" 'cd /root/stand && for file in *.log; do
      [ -e "$file" ] || continue; echo "==== $file"; cat "$file" || exit 1; done' \
      </dev/null >"$OUT/logs/machine-$name-commands.log" 2>&1; then
      log "no command logs on $name"
      UNREAD+=" $name"
    fi
    scrub "$OUT/logs/machine-$name-commands.log"
  done
}

keep_secrets_out() {
  local file found
  while IFS= read -r -d '' file; do
    scrub "$file"
  done < <(find "$OUT" -type f -print0)
  [ -n "$INVITE_KEY" ] || return 0
  found=$(sort -u "$WORK/leaked" | flat)
  if [ -n "$found" ]; then
    broke K1 "it is in $found"
  elif [ -n "$UNREAD" ]; then
    broke K1 "not every log was taken from:$UNREAD, so nobody can say that the key is not in them"
  else
    passed K1 "in no journal, no output of the installer and no log of the stand"
  fi
}

finish() {
  local number
  for number in "${ORDER[@]}"; do
    grep -qx "$number" "$STAND_SEEN" \
      || record not_proven "$number" "${WHAT[$number]}" "the run did not get there"
  done
}

cleanup() {
  local status=$?
  trap - EXIT
  set +e
  collect
  keep_secrets_out
  finish
  stop_machine "$WORK/panel.pid"
  stop_machine "$WORK/node.pid"
  [ -z "$CHANNEL" ] || kill "$CHANNEL" 2>/dev/null
  render_results "Second server on two machines" "What broke"
  rm -rf "$WORK"
  if [ "$STAND_FAILS" -ne 0 ]; then
    printf 'run.sh: %s check(s) failed\n' "$STAND_FAILS" >&2
    [ "$status" -ne 0 ] || status=1
  fi
  say "the stand finished; results in $OUT"
  exit "$status"
}

trap cleanup EXIT

python3 -I -m http.server "$CHANNEL_PORT" --bind 127.0.0.1 --directory "$RELEASE/channel" \
  >"$OUT/logs/channel.log" 2>&1 &
CHANNEL=$!
eventually 30 curl -sf -o /dev/null "http://127.0.0.1:$CHANNEL_PORT/versions/$V1/manifest.json" \
  || die "the channel is not served on 127.0.0.1:$CHANNEL_PORT"

if boot_both && prepare_both; then
  scenario || log "the scenario ended with a failure"
fi
