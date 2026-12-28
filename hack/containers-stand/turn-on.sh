#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: turn-on.sh <before|after> <clean|docker|open-podman>

Runs inside the throwaway Debian 13 machine as root. bin/ beside it holds the keel binary,
built with the products containers and demo, and the deploy directory of the release;
run.sh puts them there. install.sh installs a panel with demo alone, and the product
containers is then turned on, off and on again through keel ctl as the account keel:
nothing on the way runs keel containers setup or installs a package as root.

clean: nginx, BIND and postfix stand beside the panel and the policy is the one from before
the containers. Turn on installs Podman with its storage closed from the start and restarts
none of the neighbours, a container is made through the panel, and Turn off leaves it
running. "after clean" runs after a reboot: the container and the port rules are back, and
Turn on keeps the container and its volume.

docker: Docker of Debian with a running container. software.deny refuses the install on the
agent socket and through the panel, a request with anything more than the name of the
program is refused, Turn on restarts neither Docker nor the container, the panel creates
nothing there and no request gets shared_ids: accept.

open-podman: Podman with a container and a storage others can enter. Turn on is refused with
the command that closes the storage, and nothing on the server changes.
EOF
}

phase=${1:-}
scenario=${2:-}
case "$phase $scenario" in
  "before clean"|"after clean"|"before docker"|"before open-podman") ;;
  "-h "|"--help ") usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/turn-on-$phase.log
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
POLICY=/etc/keel/agent.yaml
STORAGE=/var/lib/containers/storage
CLOSES="chmod [^ ]+ $STORAGE"
DENIED='software[.]deny'
NAMES=/etc/containers/containers.conf.d/10-keel.conf
VOLUMES='volumes=[{"name":"data","target":"/data"}]'
EXTRAS=(
  '"shared_ids":"accept"'
  '"sharedIds":"accept"'
  '"engine":"docker"'
  '"packages":["podman"]'
  '"path":"/tmp"'
  '"modules":["accept"]'
  '"port":1003'
)
TASK=
PANEL_BEFORE=
engine=podman
if [ "$scenario" = docker ]; then
  engine=docker
fi

must() {
  local number=$1 what=$2 hold=$3 broke=$4
  shift 4
  if "$@" >>"$STAND_LOG" 2>&1; then
    ok "$number" "$what" "$hold"
  else
    fail "$number" "$what" "$broke"
    return 1
  fi
}

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json) 2>>"$STAND_LOG"; }
ask() { python3 -I ask-agent.py "$1" "$2" 2>>"$STAND_LOG"; }
answers() { ctl "$1" | jq -e 'has("data")' >/dev/null; }
state_is() {
  local state
  state=$(ctl keel.product.list | jq -r '.data.data[] | select(.id == "containers").state')
  [ "$state" = "$1" ]
}
panel_pid() { systemctl show --value --property MainPID keel.service; }
panel_is_new() {
  local pid
  pid=$(panel_pid)
  [ "$pid" != 0 ] && [ "$pid" != "$PANEL_BEFORE" ]
}
is_on() { panel_is_new && state_is enabled && answers containers.container.list; }
is_off() { panel_is_new && state_is disabled && ! answers containers.container.list; }

turn_on() {
  local answer
  PANEL_BEFORE=$(panel_pid)
  answer=$(ctl keel.product.enable id=containers) || true
  log "keel.product.enable: $answer"
  TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
  [ -n "$TASK" ]
}
task_is_over() {
  case $(ctl task.get "id=$TASK" | jq -r '.data.state') in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
task_ends() {
  local told
  eventually 600 task_is_over || true
  told=$(ctl task.get "id=$TASK") || true
  log "task.get: $told"
  [ "$(jq -r '.data.state' <<<"$told")" = "$1" ]
}
turns_on() { turn_on && task_ends "done"; }
fails_to_turn_on() { turn_on && task_ends failed; }
reason_names() {
  ctl task.get "id=$TASK" | jq -e --arg words "$1" \
    '.data.error.key == "keel.product.error.refused" and (.data.error.params.reason | test($words))'
}
turns_off() {
  local answer
  PANEL_BEFORE=$(panel_pid)
  answer=$(ctl keel.product.disable id=containers) || true
  log "keel.product.disable: $answer"
  jq -e '.data.changed' <<<"$answer" && eventually 120 is_off
}
window_tells() {
  local answer
  answer=$(ctl keel.product.enable_preview id=containers) || true
  log "keel.product.enable_preview: $answer"
  jq -e '.data.items | length > 0' <<<"$answer"
}
window_refuses() {
  local answer
  answer=$(ctl keel.product.enable_preview id=containers) || true
  log "keel.product.enable_preview: $answer"
  jq -e --arg words "$1" '.data.refused == true and (.data.banner | test($words))' <<<"$answer"
}

names_of() { "$engine" ps --format '{{.Names}}' | grep -E "^$1(-|$)"; }
runs() { [ -n "$(names_of "$1")" ]; }
started_at() { "$engine" inspect --format '{{.State.StartedAt}}' "$(names_of "$1")"; }
is_the_same_run() { [ "$(started_at "$1")" = "$(cat "out/started-$1")" ]; }
remember_run() { started_at "$1" >"out/started-$1"; }
kept() {
  {
    podman ps --all --no-trunc --format '{{.ID}} {{.Names}}'
    podman volume ls --quiet
  } | sort
}
is_kept() { diff <(kept) out/kept; }
marker_is_there() { [ "$(podman exec "$(names_of kept)" cat /data/marker)" = kept ]; }
accepted() {
  local answer
  answer=$(ctl containers.container.create "image=$IMG_NGINX" name=kept "$VOLUMES") || true
  log "containers.container.create: $answer"
  TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
  [ -n "$TASK" ]
}
creates_a_container() { eventually 180 accepted && task_ends "done" && eventually 60 runs kept; }
listed() {
  ctl containers.container.list | jq -e --arg name "$1" '[.data.data[] | .. | strings] | index($name)'
}
refuses_creation() {
  local answer
  answer=$(ctl containers.container.create "image=$IMG_NGINX" name=kept) || true
  log "containers.container.create: $answer"
  TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
  if [ -n "$TASK" ]; then
    task_ends failed || return 1
    answer=$(ctl task.get "id=$TASK")
  fi
  grep -qF 'the policy does not accept this' <<<"$answer"
}
has_only_the_old_container() { [ "$(docker ps --all --format '{{.Names}}')" = before ]; }

others_enter_the_storage() { runuser -u nobody -- ls "$STORAGE"; }
storage_is() { [ "$(stat -c '%u:%g %a' "$STORAGE")" = "$1" ]; }
has_table() { nft list table inet keel_containers; }
has_no_engine() { ! command -v podman && ! command -v docker; }
has_no_podman() { ! command -v podman; }
section_is() {
  grep -qF "engine: $1" "$POLICY" && grep -qF 'shared_ids: refuse' "$POLICY" \
    && ! grep -qF accept "$POLICY"
}
has_no_units() {
  [ ! -e /etc/systemd/system/keel-containers.service ] \
    && [ ! -e /etc/systemd/system/keel-podman.service ] && [ ! -e "$NAMES" ]
}
packages() { dpkg-query -W -f '${Package} ${db:Status-Status} ${Version}\n' | sort; }
packages_are_the_same() { diff <(packages) out/packages; }
docker_runs_as() {
  systemctl show --property MainPID --property ActiveEnterTimestampMonotonic \
    docker.service containerd.service
}
docker_was_not_restarted() { diff <(docker_runs_as) out/docker; }

neighbours() {
  local name pid
  for name in nginx named master postgres; do
    pid=$(pgrep -o -x "$name") || return 1
    printf '%s %s\n' "$name" "$(ps -o pid=,lstart= -p "$pid")"
  done
}
neighbours_run() { neighbours >out/neighbours; }
neighbours_are_the_same() { diff <(neighbours) out/neighbours; }

agent_answers() { ask host.software.list '{}' | jq -e '.ok'; }
restart_agent() { systemctl restart keel-privileged.service && eventually 30 agent_answers; }
older_policy() {
  sed -i -E '/^  software:/s/, containers\], deny: \[\]/]/' "$POLICY" \
    && ! grep -qE '^  software:.*(containers|deny)' "$POLICY" && restart_agent
}
deny_containers() {
  sed -i -E '/^  software:/s/deny: \[\]/deny: [containers]/' "$POLICY" \
    && grep -qF 'deny: [containers]' "$POLICY" && restart_agent
}
allow_containers() {
  install -m 0640 -o root -g keel out/shipped.yaml "$POLICY" && restart_agent
}
socket_refuses() {
  local answer
  answer=$(ask host.software.install "$2") || return 1
  log "host.software.install $2: $answer"
  jq -e --arg key "$1" '.ok == false and .error.key == $key' <<<"$answer"
}
extras_are_refused() {
  local extra
  for extra in "${EXTRAS[@]}"; do
    verdict E7 "a request as keel with ${extra//\"/} $1" "refused as args" \
      "taken, or refused for something else" \
      socket_refuses host.error.args "{\"program\":\"containers\",$extra}"
  done
}
job_is_over() {
  local answer
  answer=$(ask host.software.progress "{\"job\":\"$1\"}") || return 1
  log "host.software.progress: $answer"
  case $(jq -r '.data.state // empty' <<<"$answer") in
    done|failed|interrupted) printf '%s\n' "$answer" >out/job ;;
    *) return 1 ;;
  esac
}
plain_request_ends() {
  local answer job
  answer=$(ask host.software.install '{"program":"containers"}') || return 1
  log "host.software.install: $answer"
  job=$(jq -r '.data.job // empty' <<<"$answer")
  [ -n "$job" ] && eventually 300 job_is_over "$job" && jq -e '.data.state == "done"' out/job
}

install_panel() {
  run_fact bash bin/deploy/install.sh --product demo --binary "$PWD/bin/keel" \
    --listen 127.0.0.1:1500 --yes
  eventually 60 answers keel.product.list
}

tools() {
  run_fact apt-get update -q
  run_fact apt-get install -y -q --no-install-recommends jq ca-certificates
}

before_clean() {
  tools
  printf '%s\n' "postfix postfix/main_mailer_type select Internet Site" \
    "postfix postfix/mailname string stand" | debconf-set-selections
  run_fact apt-get install -y -q --no-install-recommends nginx bind9 postfix
  install_panel
  verdict E1 "the server before Turn on" "it has no engine" "an engine is there" has_no_engine
  must E1 "the policy from before the containers" "software names neither them nor deny" \
    "it is not put back" older_policy
  verdict E2 "what is beside the panel" "nginx, BIND, postfix and Postgres run" \
    "one of them does not" eventually 60 neighbours_run
  verdict E1 "the window of Turn on" "it says what turning on does" \
    "it refuses, or says nothing" window_tells
  must E1 "Turn on through the API" "the task ends well" "there is no task, or it fails" turns_on
  verdict E1 "the storage of Podman from the start" "0700" "open or missing" storage_is "0:0 700"
  must E1 "the product after the task" "it is on and its modules are loaded" \
    "it is not" eventually 120 is_on
  verdict E1 "the services of the containers" "they run" "one does not" \
    systemctl is-active keel-containers.service keel-podman.service
  verdict E1 "the section in the policy" "podman with shared_ids: refuse" "another" section_is podman
  verdict E2 "the neighbours after Turn on" "none was restarted" "one was, or is down" \
    neighbours_are_the_same

  must E3 "a container made through the panel" "it runs" "it does not" creates_a_container
  verdict E3 "the storage of Podman with a container" "0700" "open" storage_is "0:0 700"
  run_fact podman exec "$(names_of kept)" sh -c 'echo kept >/data/marker'
  remember_run kept
  kept >out/kept

  must E4 "Turn off with a running container" "it is off after a restart of the panel" \
    "it is not off" turns_off
  verdict E4 "the container with the product off" "it runs on, not restarted" \
    "it was restarted, or is down" is_the_same_run kept
  verdict E4 "keel-containers.service with the product off" "it runs" "it does not" \
    systemctl is-active keel-containers.service
  verdict E4 "the port rules with the product off" "they stand" "they are gone" has_table
  cp "$POLICY" out/agent.yaml
}

after_clean() {
  verdict E4 "the container after a reboot with the product off" "it runs" "it does not" \
    eventually 120 runs kept
  verdict E4 "the port rules after the reboot" "they stand" "they are not back" \
    eventually 60 has_table
  must E4 "the product after the reboot" "it is off" "it is not" eventually 120 state_is disabled
  remember_run kept
  packages >out/packages
  must E4 "Turn on again" "the task ends well" "there is no task, or it fails" turns_on
  must E4 "the product after that" "it is on and its modules are loaded" \
    "it is not" eventually 120 is_on
  verdict E4 "the containers and volumes" "the same" "they differ" is_kept
  verdict E4 "the container" "not restarted" "restarted, or down" is_the_same_run kept
  verdict E4 "the file in the volume" "there" "it is gone" marker_is_there
  verdict E4 "the policy" "not changed" "changed" cmp out/agent.yaml "$POLICY"
  verdict E4 "the packages" "the same" "they differ" packages_are_the_same
  verdict E4 "the storage of Podman" "0700" "open" storage_is "0:0 700"
}

before_docker() {
  tools
  run_fact apt-get install -y -q --no-install-recommends docker.io docker-cli
  pull "$IMG_NGINX" docker
  run_fact docker run --detach --name before "$IMG_NGINX"
  install_panel
  remember_run before
  docker_runs_as >out/docker
  cp "$POLICY" out/shipped.yaml

  must E7 "software.deny with containers" "the agent reads the policy" \
    "the agent does not take it" deny_containers
  cp "$POLICY" out/denied.yaml
  verdict E7 "an install as keel on the agent socket under deny" "refused by the policy" \
    "taken, or refused for something else" \
    socket_refuses host.error.policy '{"program":"containers"}'
  verdict E7 "the window of Turn on under deny" "it refuses and names software.deny" \
    "it does not refuse, or says something else" window_refuses "$DENIED"
  verdict E7 "Turn on under deny" "the task fails" "it does not fail" fails_to_turn_on
  verdict E7 "the reason of that task" "it names software.deny" "it is another" \
    reason_names "$DENIED"
  verdict E7 "the product after that" "failed" "another state" state_is failed
  verdict E7 "the policy after the refusals" "not changed" "changed" cmp out/denied.yaml "$POLICY"
  verdict E7 "the server after the refusals" "no service of containers" "there is one" has_no_units
  must E7 "the policy without deny" "it is back" "it is not" allow_containers
  extras_are_refused "before Turn on"
  verdict E7 "the policy after those requests" "not changed" "changed" \
    cmp out/shipped.yaml "$POLICY"

  must E5 "Turn on beside Docker, the same button after a failure" "the task ends well" \
    "there is no task, or it fails" turns_on
  must E5 "the product after the task" "it is on and its modules are loaded" \
    "it is not" eventually 120 is_on
  verdict E5 "Docker" "not restarted" "restarted" docker_was_not_restarted
  verdict E5 "the container" "not restarted" "restarted, or down" is_the_same_run before
  verdict E5 "a second engine" "Podman is not installed" "it is installed" has_no_podman
  verdict E5 "the section in the policy" "docker with shared_ids: refuse, no accept" \
    "another" section_is docker
  must E5 "the container of Docker in the panel" "it is listed" "it is not" \
    eventually 120 listed before
  verdict E5 "a creation through the panel" "refused over shared_ids" \
    "made, or refused for something else" refuses_creation
  verdict E5 "the containers of Docker after that" "only the old one" "there are others" \
    has_only_the_old_container

  cp "$POLICY" out/agent.yaml
  extras_are_refused "after Turn on"
  verdict E7 "a plain install as keel after Turn on" "it ends well" "it does not" \
    plain_request_ends
  verdict E7 "the policy after every request" "not changed, no accept" "changed" \
    cmp out/agent.yaml "$POLICY"
}

before_open-podman() {
  tools
  run_fact apt-get install -y -q --no-install-recommends \
    podman crun uidmap netavark aardvark-dns catatonit nftables
  pull "$IMG_NGINX" podman
  run_fact podman run --detach --name before "$IMG_NGINX"
  chmod 0755 "${STORAGE%/*}" "$STORAGE"
  install_panel
  remember_run before
  packages >out/packages
  cp "$POLICY" out/agent.yaml
  must E6 "the mode of the storage of Podman before Turn on" "0755" "another" storage_is "0:0 755"
  must E6 "the storage of Podman before Turn on" "others can enter it" "it is closed" \
    others_enter_the_storage

  verdict E6 "the window of Turn on" "it refuses and gives the chmod to run" \
    "it does not refuse, or says something else" window_refuses "$CLOSES"
  verdict E6 "Turn on" "the task fails" "it does not fail" fails_to_turn_on
  verdict E6 "the reason of that task" "it gives the chmod to run" "it is another" \
    reason_names "$CLOSES"
  verdict E6 "the product after that" "failed" "another state" state_is failed
  verdict E6 "the policy" "not changed" "changed" cmp out/agent.yaml "$POLICY"
  verdict E6 "the packages" "the same" "they differ" packages_are_the_same
  verdict E6 "the storage of Podman" "left as it was" "changed" storage_is "0:0 755"
  verdict E6 "the server" "no unit and no file of Keel for containers" "there is one" has_no_units
  verdict E6 "the container" "not restarted" "restarted, or down" is_the_same_run before
}

keep_journal() {
  journalctl --no-pager -b -u keel.service -u keel-privileged.service -u keel-software.service \
    -u keel-containers.service -u keel-podman.service \
    >"out/logs/turn-on-$phase-journal.log" 2>&1 || true
}
trap keep_journal EXIT
"${phase}_$scenario" | tee -a out/results.txt
