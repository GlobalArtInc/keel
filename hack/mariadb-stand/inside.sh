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
can show that a refusal installs no package. The steps 17 and 18 follow the step
8 on the same server. The steps 9 to 13, 15 and 16 each begin with MariaDB purged
and installed anew, the step 14 with it purged. Not meant to run on a workstation.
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
ANY=0.0.0.0:3306
SOCKET_LINK=/etc/systemd/system/sockets.target.wants/mariadb.socket
SCRIPTS=/var/lib/dpkg/info/mariadb-server
SAVED_SCRIPTS=/root/stand/mariadb-server
START_POLICY=/usr/sbin/policy-rc.d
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
  expect "the job is $JOB_STATE, not done: $JOB_KEY $JOB_DETAIL" test "$JOB_STATE" = "done"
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
  local settings found
  while [ ! -e "$STOP" ]; do
    settings=absent
    [ ! -e "$SETTINGS" ] || settings=present
    found=$(port_listeners) || found=ss-failed
    printf 'sample %s %s\n' "$settings" "${found//$'\n'/ }"
    sleep 0.2
  done
}

start_watch() {
  rm -f "$STOP"
  : >"$SAMPLES"
  watch_port >>"$SAMPLES" &
  WATCHER=$!
  expect "the watch of the port did not start" eventually 10 grep -q '^sample ' "$SAMPLES"
}

stop_watch() {
  touch "$STOP"
  expect "the watch of the port broke" wait "$WATCHER"
  cp "$SAMPLES" "$OUT/logs/port-samples-$1.log"
}

read_samples() {
  local read_of
  read_of=$(awk -v skip="$1" -v own="$LOOPBACK" '
    BEGIN { first = "none" }
    $1 != "sample" || ++line <= skip { next }
    {
      total++
      if (total == 1) first = $2
      if (NF > 2) {
        seen++
        if ($2 == "absent") uncovered++
        for (field = 3; field <= NF; field++) if ($field != own) others[$field] = 1
      } else if (!seen && $2 == "present") ahead++
    }
    END {
      list = ""
      for (other in others) list = list other " "
      printf "%d %d %d %d %s %s\n", total, seen, ahead, uncovered, first, list
    }
  ' "$SAMPLES")
  read -r TOTAL SEEN AHEAD UNCOVERED FIRST OTHERS <<<"$read_of"
}

loopback_alone() {
  expect "during the job 3306 was seen as: $OTHERS" test -z "$OTHERS"
  expect "the watch never saw 3306 listen" test "$SEEN" -gt 0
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
  start_watch
  run_job host.software.install
  stop_watch installation
  job_done
  read_samples 0
  loopback_alone
  expect "3306 does not listen on 127.0.0.1 alone now" port_is_local
  state_is installed
  service_is active enabled
  expect "$SETTINGS is not a root:root 0644 file" \
    test "$(stat -c '%F %U:%G %a' "$SETTINGS" 2>&1)" = "regular file root:root 644"
  expect "$SETTINGS does not bind to 127.0.0.1" grep -qx 'bind-address = 127.0.0.1' "$SETTINGS"
  no_marks
  report 2 "installation, with 3306 on 127.0.0.1 alone while it runs" \
    "$TOTAL samples of ss, $SEEN of them with $LOOPBACK"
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

live_dumps() {
  local said
  said=$(KEEL_TEST_MARIADB=/usr/bin bin/host-agent-tests \
    a_live_dump_ --ignored --test-threads=1 2>&1) || true
  printf '%s\n' "$said" >"$OUT/logs/live-dumps.log"
  expect "the tests did not pass, see live-dumps.log" grep -qF 'test result: ok. 5 passed' <<<"$said"
  report 17 "the tests a_live_dump_* against this server"
}

live_logins() {
  local said
  said=$(KEEL_TEST_MARIADB=/usr/bin bin/host-agent-tests \
    a_live_login_ --ignored 2>&1) || true
  printf '%s\n' "$said" >"$OUT/logs/live-logins.log"
  expect "the test did not pass, see live-logins.log" grep -qF 'test result: ok. 1 passed' <<<"$said"
  report 18 "the test a_live_login_comes_back_with_its_former_password against this server"
}

mariadb_packages() {
  dpkg-query -W -f='${db:Status-Abbrev} ${Package}\n' 'mariadb-*' 'libmariadb*' mysql-common 2>/dev/null \
    | awk '$1 != "un" && $1 != "pn" { print $2 }'
}

scrub() {
  local packages
  mapfile -t packages < <(mariadb_packages)
  if [ "${#packages[@]}" -gt 0 ]; then
    expect "apt could not purge the packages of MariaDB" "${APT[@]}" purge -y -q "${packages[@]}"
  fi
  mapfile -t packages < <(mariadb_packages)
  if [ "${#packages[@]}" -gt 0 ]; then
    expect "dpkg could not purge ${packages[*]}" dpkg --purge "${packages[@]}"
  fi
  mapfile -t packages < <(mariadb_packages)
  expect "these packages outlived the purge: ${packages[*]}" test "${#packages[@]}" -eq 0
  expect "the data and the settings could not be deleted" rm -rf "$DATA" /etc/mysql
  rm -f "$MARKS/mariadb.installing" "$MARKS/mariadb.removing" "$SOCKET_LINK"
  systemctl daemon-reload
  systemctl reset-failed mariadb.service mariadb.socket >>"$LOG" 2>&1 || true
}

fresh_server() {
  scrub
  run_job host.software.install
  job_done
  state_is installed
}

inode() { stat -c %i "$1" 2>/dev/null || printf 'none'; }

replace_script() {
  expect "the $1 of mariadb-server could not be saved" cp -p "$SCRIPTS.$1" "$SAVED_SCRIPTS.$1"
  printf '#!/bin/sh\n%s\n' "$2" >"$SCRIPTS.$1"
}

restore_script() {
  expect "the $1 of mariadb-server could not be put back" cp -p "$SAVED_SCRIPTS.$1" "$SCRIPTS.$1"
}

dpkg_says() {
  DPKG_STATUS=$(dpkg-query -W -f='${db:Status-Abbrev}' mariadb-server 2>&1)
  DPKG_STATUS=${DPKG_STATUS% }
  expect "dpkg-query says '$DPKG_STATUS', not '$1'" test "$DPKG_STATUS" = "$1"
}

unpacked_in_job() {
  local found
  found=$(sed -n 's/^Unpacking \([^ :]*\).*/\1/p' "$OUT/logs/job-$JOBS-install.log" | sort -u | tr '\n' ' ')
  expect "the job unpacked '${found% }', not '$1'" test "${found% }" = "$1"
}

cut_removal() {
  local script=$1 status=$3
  replace_script "$script" "$2"
  run_job host.software.remove
  restore_script "$script"
  job_failed host.error.exec_failed
  dpkg_says "$status"
  expect "the mark mariadb.removing is not there" test -e "$MARKS/mariadb.removing"
  expect "$SETTINGS is gone" test -f "$SETTINGS"
  state_is partial
}

make_newer_flag() {
  local candidate
  candidate=$(apt-cache policy mariadb-server | awk '$1 == "Candidate:" { print $2 }')
  OFFERED=${candidate#*:}
  expect "apt offers no version of mariadb-server: '$candidate'" \
    grep -qE '^[0-9]+\.[0-9]+\.' <<<"$OFFERED"
  NEWER=$((${OFFERED%%.*} + 1)).0
  OFFERED=$(cut -d . -f 1,2 <<<"$OFFERED")
  FLAG=$DATA/debian-$NEWER.flag
  expect "the flag $FLAG could not be written" touch "$FLAG"
}

newer_data_refused() {
  local data_file=$1 data_directory=$2 beside=$3
  job_failed host.error.foreign
  detail_names "version $NEWER"
  detail_names "offers $OFFERED"
  expect "$DATA is another directory" test "$(inode "$DATA")" = "$data_directory"
  expect "$DATA/ibdata1 is gone or new" test "$(inode "$DATA/ibdata1")" = "$data_file"
  expect "something appeared or left beside $DATA: $(ls -d /var/lib/mysql* | tr '\n' ' ')" \
    test "$(ls -di /var/lib/mysql*)" = "$beside"
}

cut_removal_then_install() {
  local data_file data_directory beside packages cut down started=dpkg
  fresh_server
  data_file=$(inode "$DATA/ibdata1")
  data_directory=$(inode "$DATA")
  expect "there is no $DATA/ibdata1 to compare with" test "$data_file" != none
  cut_removal postrm 'exit 1' rH
  cut=$DPKG_STATUS
  down=$(systemctl is-active mariadb.service)
  make_newer_flag
  beside=$(ls -di /var/lib/mysql*)
  packages=$(all_versions)
  run_job host.software.install
  newer_data_refused "$data_file" "$data_directory" "$beside"
  unpacked_in_job ''
  dpkg_says rH
  expect "the packages of the machine changed" test "$(all_versions)" = "$packages"
  expect "the refusal took the mark mariadb.removing" test -e "$MARKS/mariadb.removing"
  state_is partial
  rm -f "$FLAG"
  start_watch
  run_job host.software.install
  stop_watch repair
  job_done
  read_samples 0
  loopback_alone
  expect "3306 listened in $UNCOVERED samples without $SETTINGS" test "$UNCOVERED" -eq 0
  unpacked_in_job mariadb-server
  dpkg_says ii
  ! grep -qx 'start mariadb' "$OUT/logs/job-$JOBS-install.log" || started="the agent"
  state_is installed
  package_installed mariadb-server
  service_is active enabled
  expect "3306 does not listen on 127.0.0.1 alone" port_is_local
  expect "$DATA/ibdata1 is another file" test "$(inode "$DATA/ibdata1")" = "$data_file"
  expect "$DATA is another directory" test "$(inode "$DATA")" = "$data_directory"
  no_marks
  report 9 "an installation over a removal that was cut refuses newer data and then brings the server back" \
    "dpkg-query said '$cut', the service was $down, started by $started"
}

cut_removal_then_removal() {
  local data_file down
  fresh_server
  data_file=$(inode "$DATA/ibdata1")
  cut_removal postrm 'exit 1' rH
  down=$(systemctl is-active mariadb.service)
  expect "the server still runs, so the removal may have asked it" test "$down" != active
  run_job host.software.remove
  job_done
  state_is absent
  package_not_installed mariadb-server
  expect "$DATA/ibdata1 is gone or new" test "$(inode "$DATA/ibdata1")" = "$data_file"
  no_marks
  report 10 "a removal that was cut is finished without asking the server" \
    "dpkg-query said '$DPKG_STATUS', the service was $down"
}

all_versions() {
  dpkg-query -W -f='${Package} ${Version}\n' | sort
}

all_packages() {
  dpkg-query -W -f='${Package} ${db:Status-Abbrev} ${Version}\n' | sort
}

newer_data() {
  local data_file data_directory beside packages refusal
  fresh_server
  run_job host.software.remove
  job_done
  make_newer_flag
  data_file=$(inode "$DATA/ibdata1")
  data_directory=$(inode "$DATA")
  beside=$(ls -di /var/lib/mysql*)
  packages=$(all_packages)
  run_job host.software.install
  newer_data_refused "$data_file" "$data_directory" "$beside"
  refusal=$JOB_DETAIL
  expect "the packages of the machine changed" test "$(all_packages)" = "$packages"
  state_is absent
  no_marks
  rm -f "$FLAG"
  run_job host.software.install
  job_done
  state_is installed
  service_is active enabled
  expect "$DATA/ibdata1 is another file" test "$(inode "$DATA/ibdata1")" = "$data_file"
  no_marks
  report 11 "data of a newer version refuses the installation and stays where it is" "$refusal"
}

socket_enabled() {
  local refusal enabled active listening
  fresh_server
  expect "the administrator could not enable mariadb.socket" systemctl enable mariadb.socket
  run_job host.software.remove
  job_done
  expect "the removal took the enablement of mariadb.socket" test -L "$SOCKET_LINK"
  run_job host.software.install
  job_failed host.error.foreign
  detail_names "mariadb.socket"
  refusal=$JOB_DETAIL
  enabled=$(systemctl is-enabled mariadb.socket 2>&1)
  active=$(systemctl is-active mariadb.socket 2>&1)
  listening=$(port_listeners | tr '\n' ' ')
  expect "mariadb.socket is $enabled, so it was touched" test "$enabled" = enabled
  service_is inactive disabled
  state_is partial
  expect "mariadb.socket could not be turned off" systemctl disable --now mariadb.socket
  run_job host.software.install
  job_done
  state_is installed
  service_is active enabled
  expect "3306 does not listen on 127.0.0.1 alone" port_is_local
  no_marks
  report 12 "an enabled mariadb.socket fails the installation until it is turned off" \
    "$refusal; after the refusal the socket was $enabled and $active, 3306 listened on '${listening% }'"
}

lost_and_found() {
  local directory=$DATA/lost+found shown=no databases
  fresh_server
  expect "$directory could not be made" install -d -m 0700 -o root -g root "$directory"
  databases=$(mariadb --batch --skip-column-names -e 'SHOW DATABASES')
  [[ $databases != *lost+found* ]] || shown=yes
  run_job host.software.remove
  job_done
  state_is absent
  package_not_installed mariadb-server
  expect "$directory is not as it was" \
    test "$(stat -c '%F %U:%G %a' "$directory" 2>&1)" = "directory root:root 700"
  no_marks
  report 13 "a lost+found in the data does not hold the removal of an empty server" \
    "the server listed it among its databases: $shown"
}

window_of_apt() {
  local before_job
  scrub
  package_not_installed mariadb-server
  expect "$DATA exists" test ! -e "$DATA"
  expect "$SETTINGS exists" test ! -e "$SETTINGS"
  start_watch
  expect "the foreign listener did not start" systemd-run --quiet --collect --unit=keel-stand-foreign \
    python3 -c \
    'import socket, time; s = socket.socket(); s.bind(("0.0.0.0", 3306)); s.listen(); time.sleep(3600)'
  expect "the watch did not see the foreign address $ANY" \
    eventually 30 grep -qE "^sample .* $ANY( |$)" "$SAMPLES"
  sleep 1
  expect "the foreign listener could not be stopped" systemctl stop keel-stand-foreign.service
  expect "3306 is still taken after the foreign listener stopped" eventually 30 port_is_free
  sleep 0.5
  before_job=$(grep -c '^sample ' "$SAMPLES")
  run_job host.software.install
  stop_watch window
  job_done
  read_samples "$before_job"
  loopback_alone
  expect "the watch began the job with $SETTINGS $FIRST" test "$FIRST" = absent
  expect "3306 listened in $UNCOVERED samples without $SETTINGS" test "$UNCOVERED" -eq 0
  expect "no sample shows $SETTINGS before the first listener" test "$AHEAD" -gt 0
  state_is installed
  no_marks
  report 14 "on clean data the settings of the panel are there before 3306 first listens" \
    "the watch saw $ANY of the control; $TOTAL samples of the job, $AHEAD with the file and no listener, then $SEEN with $LOOPBACK"
}

killed_removal_then_install() {
  local data_file cut repaired
  fresh_server
  data_file=$(inode "$DATA/ibdata1")
  cut_removal prerm \
    'systemctl stop mariadb.service; kill -KILL "$(cut -d " " -f 4 "/proc/$PPID/stat")" "$PPID"; exit 1' rF
  cut=$DPKG_STATUS
  expect "the server still runs" test "$(systemctl is-active mariadb.service)" = inactive
  expect "$START_POLICY is there already" test ! -e "$START_POLICY"
  printf '#!/bin/sh\nexit 101\n' >"$START_POLICY"
  chmod 0755 "$START_POLICY"
  run_job host.software.install
  rm -f "$START_POLICY"
  job_done
  unpacked_in_job ''
  package_installed mariadb-server
  repaired=$(dpkg-query -W -f='${db:Status-Abbrev}' mariadb-server 2>&1)
  expect "the agent did not start the server that dpkg left down" \
    grep -qx 'start mariadb' "$OUT/logs/job-$JOBS-install.log"
  state_is installed
  service_is active enabled
  expect "3306 does not listen on 127.0.0.1 alone" port_is_local
  expect "$DATA/ibdata1 is another file" test "$(inode "$DATA/ibdata1")" = "$data_file"
  no_marks
  report 15 "an installation over a removal killed before the files were gone, with dpkg kept from starting the server" \
    "dpkg-query said '$cut' and then '${repaired% }'"
}

unconfigured_server() {
  local data_file archive cut refusal
  fresh_server
  data_file=$(inode "$DATA/ibdata1")
  archive=$(find /var/cache/apt/archives -name 'mariadb-server_*.deb' | head -n 1)
  expect "dpkg could not unpack '$archive'" dpkg --unpack "$archive"
  replace_script postinst 'exit 1'
  expect "dpkg configured the package without its postinst" \
    bash -c '! dpkg --configure mariadb-server'
  dpkg_says iF
  cut=$DPKG_STATUS
  state_is partial
  run_job host.software.install
  job_failed host.error.exec_failed
  detail_names mariadb-server
  refusal=$JOB_DETAIL
  dpkg_says iF
  expect "the failure took the service out of the start of the host" \
    test "$(systemctl is-enabled mariadb.service 2>&1)" = enabled
  restore_script postinst
  run_job host.software.install
  job_done
  unpacked_in_job ''
  dpkg_says ii
  state_is installed
  service_is active enabled
  expect "3306 does not listen on 127.0.0.1 alone" port_is_local
  expect "$DATA/ibdata1 is another file" test "$(inode "$DATA/ibdata1")" = "$data_file"
  no_marks
  report 16 "a package that is unpacked and not configured is only configured" \
    "dpkg-query said '$cut', and with the postinst still broken: $refusal"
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
live_dumps
live_logins
cut_removal_then_install
cut_removal_then_removal
newer_data
socket_enabled
lost_and_found
window_of_apt
killed_removal_then_install
unconfigured_server
