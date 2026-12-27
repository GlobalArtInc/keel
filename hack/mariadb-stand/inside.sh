#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

usage() {
  cat <<EOF
usage: inside.sh

Runs inside the throwaway Debian 13 machine as root. bin/ beside it holds the
keel binary, the test binary of keel-host-agent, the agent.yaml a release ships
and keel-privileged.service; run.sh puts them there. It starts the agent the way
an installation does, asks it over its socket as the user keel to install and
remove MariaDB, and looks at what that left on the machine. One line per step
goes to out/results.txt:

  ok|FAIL <number> <what>[: <fact or faults>]

The step 7, the taken port, runs second: only a machine that never had MariaDB
can show that a refusal installs no package. Not meant to run on a workstation.
EOF
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

export DEBIAN_FRONTEND=noninteractive
OUT=$PWD/out
LOG=$OUT/logs/checks.log
CALLS=$OUT/logs/calls.log
SAMPLES=$OUT/logs/port-samples.log
RESULTS=$OUT/results.txt
STOP=/run/keel-stand-stop-watching
LIBEXEC=/usr/local/libexec/keel-stand
SOCKET=/run/keel/agent.sock
MARKS=/var/lib/keel-software
SETTINGS=/etc/mysql/mariadb.conf.d/70-keel-panel.cnf
ADMIN_SETTINGS=/etc/mysql/mariadb.conf.d/99-admin.cnf
DATA=/var/lib/mysql
LOOPBACK=127.0.0.1:3306
JOB_WAIT=600
APT=(apt-get -o DPkg::Lock::Timeout=300)
mkdir -p "$OUT/logs"
: >"$RESULTS"

die() { printf 'inside.sh: %s\n' "$1" >&2; exit 1; }

collect() {
  journalctl --no-pager -b -u keel-privileged.service -u keel-software.service \
    >"$OUT/logs/journal-agent.log" 2>&1 || true
  journalctl --no-pager -b -u mariadb.service >"$OUT/logs/journal-mariadb.log" 2>&1 || true
}
trap collect EXIT

eventually() {
  local seconds=$1
  shift
  local deadline=$((SECONDS + seconds))
  until "$@"; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 0.2
  done
}

prepare() {
  cloud-init status --wait >/dev/null || printf 'cloud-init ended degraded\n'
  "${APT[@]}" update -q
  "${APT[@]}" install -y -q --no-install-recommends jq iproute2
  groupadd --system keel
  useradd --system --gid keel --home-dir /var/lib/keel --no-create-home \
    --shell /usr/sbin/nologin keel
  install -d -m 0755 /opt/keel /opt/keel/bin /etc/keel "$LIBEXEC"
  install -m 0755 bin/keel /opt/keel/bin/current
  install -m 0640 -o root -g keel bin/agent.yaml /etc/keel/agent.yaml
  install -m 0644 bin/keel-privileged.service /etc/systemd/system/keel-privileged.service
  install -m 0644 agent.py "$LIBEXEC/agent.py"
  systemctl daemon-reload
  systemctl start keel-privileged.service
  eventually 30 test -S "$SOCKET" || die "the agent did not open $SOCKET"
}

call() {
  local op=$1 args=$2 answer
  answer=$(runuser -u keel -- python3 "$LIBEXEC/agent.py" "$op" "$args") || return 1
  printf '%s %s -> %s\n' "$op" "$args" "$answer" >>"$CALLS"
  jq -ce 'select(.ok) | .data' <<<"$answer"
}

program() {
  call host.software.list '{}' | jq -ce '.programs[] | select(.id == "mariadb")'
}

FAULTS=()

expect() {
  local why=$1
  shift
  printf '+ %s\n' "$why" >>"$LOG"
  if ! "$@" >>"$LOG" 2>&1; then
    FAULTS+=("$why")
  fi
}

report() {
  local number=$1 what=$2 fact=${3:-} line faults
  if [ "${#FAULTS[@]}" -eq 0 ]; then
    line="ok $number $what${fact:+: $fact}"
  else
    faults=$(printf '%s; ' "${FAULTS[@]}")
    line="FAIL $number $what: ${faults%; }${fact:+ ($fact)}"
  fi
  line=${line//$'\n'/ }
  printf '%s\n' "$line" | tee -a "$RESULTS"
  FAULTS=()
}

run_job() {
  local op=$1 started job progress from=0 more deadline
  JOB_STATE=unknown
  JOB_KEY=
  JOB_DETAIL=
  JOBS=$((JOBS + 1))
  local joblog=$OUT/logs/job-$JOBS-${op##*.}.log
  if ! started=$(call "$op" '{"program":"mariadb"}'); then
    JOB_STATE=refused
    JOB_DETAIL="the agent refused $op, see calls.log"
    return
  fi
  job=$(jq -r .job <<<"$started")
  deadline=$((SECONDS + JOB_WAIT))
  while [ "$SECONDS" -lt "$deadline" ]; do
    if ! progress=$(call host.software.progress "{\"job\":\"$job\",\"from\":$from}"); then
      JOB_DETAIL="the progress of the job $job could not be read"
      return
    fi
    jq -r '.log.lines[]' <<<"$progress" >>"$joblog"
    from=$(jq -r .log.next <<<"$progress")
    more=$(jq -r .log.more <<<"$progress")
    JOB_STATE=$(jq -r .state <<<"$progress")
    if [ "$JOB_STATE" != running ] && [ "$more" = false ]; then
      JOB_KEY=$(jq -r '.error.key // ""' <<<"$progress")
      JOB_DETAIL=$(jq -r '.error.detail // ""' <<<"$progress")
      return
    fi
    sleep 0.5
  done
  JOB_DETAIL="the job $job is not over after ${JOB_WAIT}s"
}

job_done() {
  expect "the job is $JOB_STATE, not done: $JOB_KEY $JOB_DETAIL" test "$JOB_STATE" = done
}

job_failed() {
  expect "the job is $JOB_STATE, not failed" test "$JOB_STATE" = failed
  expect "the error is '$JOB_KEY $JOB_DETAIL', not $1" test "$JOB_KEY" = "$1"
}

detail_names() {
  expect "the error does not say '$1': $JOB_DETAIL" grep -qF -- "$1" <<<"$JOB_DETAIL"
}

state_is() {
  local found
  found=$(program | jq -r .state) || found=unread
  expect "the program is $found, not $1" test "$found" = "$1"
}

package_status() {
  dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null || printf 'not-installed'
}

package_installed() {
  expect "the package $1 is not installed" test "$(package_status "$1")" = installed
}

package_not_installed() {
  local found
  found=$(package_status "$1")
  case $found in
    not-installed|config-files) ;;
    *) FAULTS+=("the package $1 is $found") ;;
  esac
}

service_is() {
  local active enabled
  active=$(systemctl is-active mariadb.service 2>/dev/null) || true
  enabled=$(systemctl is-enabled mariadb.service 2>/dev/null) || true
  expect "the service is $active, not $1" test "$active" = "$1"
  expect "the service is $enabled, not $2" test "$enabled" = "$2"
}

no_marks() {
  expect "the mark mariadb.installing is left" test ! -e "$MARKS/mariadb.installing"
  expect "the mark mariadb.removing is left" test ! -e "$MARKS/mariadb.removing"
}

port_listeners() {
  local all
  all=$(ss -ltnH) || return 1
  awk '$4 ~ /:3306$/ { print $4 }' <<<"$all"
}

port_is_free() {
  local found
  found=$(port_listeners) && [ -z "$found" ]
}

port_is_local() { [ "$(port_listeners)" = "$LOOPBACK" ]; }

watch_port() {
  while [ ! -e "$STOP" ]; do
    port_listeners || printf 'ss-failed\n'
    printf 'sample\n'
    sleep 0.2
  done
}

clean_system() {
  local listed
  package_not_installed mariadb-server
  package_not_installed mariadb-client
  expect "$DATA exists" test ! -e "$DATA"
  listed=$(call host.software.list '{}') || listed='{}'
  expect "a job is listed or the list is not read" jq -e 'has("job") and .job == null' <<<"$listed"
  expect "mariadb is not absent, installable and allowed" jq -e \
    '.programs[] | select(.id == "mariadb") | .state == "absent" and .installable and .allowed' \
    <<<"$listed"
  report 1 "a clean system lists mariadb as absent and installable"
}

taken_port() {
  local package
  expect "the other program did not start" systemd-run --quiet --collect --unit=keel-stand-squatter \
    python3 -c \
    'import socket, time; s = socket.socket(); s.bind(("127.0.0.1", 3306)); s.listen(); time.sleep(3600)'
  expect "the other program did not take 3306" eventually 30 port_is_local
  run_job host.software.install
  job_failed host.error.port
  for package in mariadb-server mariadb-client mariadb-server-core; do
    package_not_installed "$package"
  done
  expect "$SETTINGS was written" test ! -e "$SETTINGS"
  state_is absent
  no_marks
  expect "the other program could not be stopped" systemctl stop keel-stand-squatter.service
  expect "3306 is still taken after the other program stopped" eventually 30 port_is_free
  report 7 "another program on 3306 refuses the installation before any package" "$JOB_DETAIL"
}

installation() {
  local watcher samples seen others
  rm -f "$STOP"
  : >"$SAMPLES"
  watch_port >>"$SAMPLES" &
  watcher=$!
  expect "the watch of the port did not start" eventually 10 grep -qx sample "$SAMPLES"
  run_job host.software.install
  touch "$STOP"
  expect "the watch of the port broke" wait "$watcher"
  job_done
  samples=$(grep -cx sample "$SAMPLES") || true
  seen=$(grep -cxF "$LOOPBACK" "$SAMPLES") || true
  others=$(grep -vxF -e sample -e "$LOOPBACK" "$SAMPLES" | sort -u | tr '\n' ' ') || true
  expect "during the job 3306 was seen as: $others" test -z "$others"
  expect "the watch never saw 3306 listen" test "$seen" -gt 0
  expect "3306 does not listen on 127.0.0.1 alone now" port_is_local
  state_is installed
  service_is active enabled
  expect "$SETTINGS is not a root:root 0644 file" \
    test "$(stat -c '%F %U:%G %a' "$SETTINGS" 2>&1)" = "regular file root:root 644"
  expect "$SETTINGS does not bind to 127.0.0.1" grep -qx 'bind-address = 127.0.0.1' "$SETTINGS"
  no_marks
  report 2 "installation, with 3306 on 127.0.0.1 alone while it runs" \
    "$samples samples of ss, $seen of them with $LOOPBACK"
}

empty_removal() {
  DATA_FILE=$(stat -c %i "$DATA/ibdata1" 2>/dev/null) || DATA_FILE=none
  run_job host.software.remove
  job_done
  state_is absent
  package_not_installed mariadb-server
  package_installed mariadb-client
  expect "$DATA/mysql is gone" test -d "$DATA/mysql"
  expect "$DATA/ibdata1 is gone or new" \
    test "$(stat -c %i "$DATA/ibdata1" 2>&1)" = "$DATA_FILE"
  expect "$SETTINGS is gone" test -f "$SETTINGS"
  expect "3306 still listens" port_is_free
  no_marks
  report 3 "removal of an empty server keeps the data, the settings and the client"
}

installation_again() {
  run_job host.software.install
  job_done
  state_is installed
  service_is active enabled
  expect "$DATA/ibdata1 is not the file of the first installation" \
    test "$(stat -c %i "$DATA/ibdata1" 2>&1)" = "$DATA_FILE"
  expect "3306 does not listen on 127.0.0.1 alone" port_is_local
  no_marks
  report 4 "installation on the data that was left"
}

held_removal() {
  local refusal
  expect "root could not make a database and a user" mariadb -e \
    "CREATE DATABASE shop; CREATE USER 'shop'@'localhost' IDENTIFIED BY 'stand-only';"
  run_job host.software.remove
  job_failed host.error.held
  detail_names "the database shop"
  detail_names "the user shop@localhost"
  refusal=$JOB_DETAIL
  package_installed mariadb-server
  state_is installed
  service_is active enabled
  no_marks
  expect "root could not drop the database and the user" mariadb -e \
    "DROP DATABASE shop; DROP USER 'shop'@'localhost';"
  run_job host.software.remove
  job_done
  state_is absent
  package_not_installed mariadb-server
  report 5 "a database and a user hold the removal, and it passes without them" "$refusal"
}

admin_file() {
  sha256sum "$ADMIN_SETTINGS" && stat -c '%U:%G %a %Y' "$ADMIN_SETTINGS"
}

foreign_settings() {
  local before after refusal
  install -d -m 0755 /etc/mysql/mariadb.conf.d
  printf '[mysqld]\nbind-address = 0.0.0.0\n' >"$ADMIN_SETTINGS"
  chmod 0644 "$ADMIN_SETTINGS"
  before=$(admin_file) || before=unread
  run_job host.software.install
  job_failed host.error.foreign
  detail_names "0.0.0.0"
  refusal=$JOB_DETAIL
  service_is inactive disabled
  expect "3306 still listens" port_is_free
  after=$(admin_file) || after=gone
  expect "the file of the administrator changed" test "$after" = "$before"
  state_is partial
  rm -f "$ADMIN_SETTINGS"
  run_job host.software.install
  job_done
  state_is installed
  service_is active enabled
  expect "3306 does not listen on 127.0.0.1 alone" port_is_local
  no_marks
  report 6 "settings of the administrator fail the installation until they are gone" "$refusal"
}

live_questions() {
  local said
  said=$(KEEL_TEST_MARIADB=/usr/bin bin/host-agent-tests \
    a_live_server_answers_both_questions --ignored 2>&1) || true
  printf '%s\n' "$said" >"$OUT/logs/live-test.log"
  expect "the test did not pass, see live-test.log" grep -qF 'test result: ok. 1 passed' <<<"$said"
  report 8 "the test a_live_server_answers_both_questions against this server"
}

prepare
JOBS=0
set +e
clean_system
taken_port
installation
empty_removal
installation_again
held_removal
foreign_settings
live_questions
