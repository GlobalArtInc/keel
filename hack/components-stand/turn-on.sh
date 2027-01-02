#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: turn-on.sh <before|admin|mail>

Runs inside the throwaway Debian 13 machine as root. bin/ beside it holds the keel binary,
built with the products demo, dns and panel, and the deploy directory of the release;
run.sh puts them there.

before: install.sh installs a panel with demo alone, so no program of hosting is on the
server, and the product dns is enabled without installing anything. The product panel is then
turned on through keel ctl as the account keel: its task installs the web server, turns the
product on and restarts the panel. FTP and DNS are turned on as components: the task ends
well, the service answers on its port, the component list shows it on and a second call
installs nothing. Turn on of mail beside a foreign /etc/postfix/main.cf is refused and
changes nothing.

admin: creates the first administrator with \$STAND_PASSWORD for the screenshots and turns
FTP off, so that the list has a row with programs to install and a row without.

mail: FTP is turned on again with no task; with the foreign file gone, mail is turned on like
the others.
EOF
}

phase=${1:-}
case "$phase" in
  before|admin|mail) ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/turn-on-$phase.log
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
MAIN_CF=/etc/postfix/main.cf
FOREIGN='main[.]cf'
INSTALLS=keel.component.setup
PROGRAMS=(nginx php-fpm vsftpd postfix dovecot-core bind9)
TASK=
ANSWER=
TASK_ANSWER=
PANEL_BEFORE=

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
answers() { ctl "$1" | jq -e 'has("data")' >/dev/null; }
panel_pid() { systemctl show --value --property MainPID keel.service; }
panel_is_new() {
  local pid
  pid=$(panel_pid)
  [ "$pid" != 0 ] && [ "$pid" != "$PANEL_BEFORE" ]
}

product_is() {
  ctl keel.product.list \
    | jq -e --arg id "$1" --arg state "$2" '.data.data[] | select(.id == $id) | .state == $state'
}
product_is_after_restart() { panel_is_new && product_is "$@"; }
enable_without_programs() {
  local answer
  PANEL_BEFORE=$(panel_pid)
  answer=$(ctl keel.product.enable "id=$1" install=false) || true
  log "keel.product.enable $1: $answer"
  jq -e '.data.changed' <<<"$answer" && eventually 180 product_is_after_restart "$1" unfinished
}
window_of_panel() {
  local answer
  answer=$(ctl keel.product.enable_preview id=panel) || true
  log "keel.product.enable_preview panel: $answer"
  jq -e '(.data.items[0] | test("^Will be installed: nginx, PHP"))
    and (.data.text | test("Mail, FTP and MariaDB"))' <<<"$answer"
}
product_turns_on() {
  local answer
  answer=$(ctl keel.product.enable "id=$1") || true
  log "keel.product.enable $1: $answer"
  TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
  [ -n "$TASK" ] && task_ends "done"
}
may_write_transfers() {
  systemctl show --value --property ReadWritePaths keel.service | grep -q keel-panel-transfer
}

row_is() {
  local row
  row=$(ctl keel.component.list | jq -c --arg id "$1" '.data.data[] | select(.id == $id)') || return 1
  log "keel.component.list: $row"
  jq -e "$2" <<<"$row"
}
offers_to_install() { row_is "$1" '.installs == true'; }
shows_on() { row_is "$1" '.state == "on" and .installs != true and .stateText == null'; }
shows_off() { row_is "$1" '(.state == "off" or .state == "failed") and .startable'; }

turn_on() {
  ANSWER=$(ctl keel.component.on "ids=[\"$1\"]") || true
  log "keel.component.on $1: $ANSWER"
  TASK=$(jq -r '.data.task.id // empty' <<<"$ANSWER")
  [ -n "$TASK" ]
}
turns_off() {
  local answer
  answer=$(ctl keel.component.off "ids=[\"$1\"]") || true
  log "keel.component.off $1: $answer"
  jq -e '.data.changed' <<<"$answer" && eventually 60 row_is "$1" '.state == "off"'
}
task_is_over() {
  local state
  TASK_ANSWER=$(ctl task.get "id=$TASK") || return 1
  state=$(jq -r '.data.state' <<<"$TASK_ANSWER")
  case $state in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
task_ends() {
  eventually 900 task_is_over || true
  log "task.get: $TASK_ANSWER"
  [ "$(jq -r '.data.state' <<<"$TASK_ANSWER")" = "$1" ]
}
turns_on() { turn_on "$1" && task_ends "done"; }

packages() { dpkg-query -W -f '${Package} ${db:Status-Status} ${Version}\n' | sort; }
packages_are_the_same() { diff <(packages) out/packages; }
install_tasks() { ctl task.list "search=$INSTALLS" | jq -e '.data.total'; }

repeats_quietly() {
  local answer before
  before=$(install_tasks) || return 1
  packages >out/packages
  answer=$(ctl keel.component.on "ids=[\"$1\"]") || return 1
  log "keel.component.on $1 again: $answer"
  jq -e '.data.changed == false and (.data | has("task") | not)' <<<"$answer" || return 1
  sleep 5
  [ "$(install_tasks)" = "$before" ] && packages_are_the_same
}

answers_http() { curl -sS -o /dev/null --max-time 5 http://127.0.0.1/; }
greets() {
  local said
  said=$(timeout 5 bash -c "exec 3<>/dev/tcp/127.0.0.1/$1 && head -n 1 <&3") || true
  log "port $1: $said"
  [[ $said == "$2"* ]]
}
answers_dns() {
  local answer
  answer=$(dig +time=3 +tries=1 @127.0.0.1 version.bind CH TXT) || true
  log "$answer"
  grep -q 'status: NOERROR' <<<"$answer"
}

is_installed() {
  [ "$(dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null)" = installed ]
}
has_no_programs() {
  local program
  for program in "${PROGRAMS[@]}"; do
    if is_installed "$program"; then
      log "$program is installed"
      return 1
    fi
  done
}

offered_and_turned_on() {
  local number=$1 id=$2
  verdict "$number" "the list before Turn on of $id" "it offers to install" "it does not" \
    offers_to_install "$id"
  PANEL_BEFORE=$(panel_pid)
  must "$number" "Turn on of $id" "the task ends well" "there is no task, or it fails" turns_on "$id"
}

stays_on() {
  local number=$1 id=$2
  verdict "$number" "the list after Turn on of $id" "it shows it on" "it does not" \
    eventually 120 shows_on "$id"
  verdict "$number" "a second Turn on of $id" "no task and no package" "it installs again" \
    repeats_quietly "$id"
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

web_server() {
  verdict W1 "the window of the product panel" "it names nginx, PHP and what stays off" \
    "it does not" window_of_panel
  PANEL_BEFORE=$(panel_pid)
  must W1 "Turn on of the product panel" "the task ends well" "there is no task, or it fails" \
    product_turns_on panel
  must W1 "the product panel" "on after a restart of the panel" "it is not" \
    eventually 180 product_is_after_restart panel enabled
  verdict W1 "the folder of uploads" "keel.service may write it" "it may not" may_write_transfers
  verdict W1 "port 80" "HTTP answers" "nothing answers" eventually 60 answers_http
  stays_on W1 hosting.site
}

ftp_server() {
  offered_and_turned_on F1 hosting.ftp
  verdict F1 "port 21" "FTP greets" "it does not" eventually 60 greets 21 220
  stays_on F1 hosting.ftp
}

name_server() {
  offered_and_turned_on D1 dns
  verdict D1 "port 53" "BIND answers a query" "it does not" eventually 60 answers_dns
  stays_on D1 dns
  verdict D1 "the product dns" "nothing is left to finish" "it is not enabled" product_is dns enabled
}

window_refuses() {
  local answer
  answer=$(ctl keel.component.on_preview "ids=[\"$1\"]") || true
  log "keel.component.on_preview $1: $answer"
  jq -e --arg words "$FOREIGN" '.data.refused == true and (.data.banner | test($words))' <<<"$answer"
}
refused_over_main_cf() {
  if turn_on hosting.mail; then
    task_ends failed && ctl task.get "id=$TASK" \
      | jq -e --arg words "$FOREIGN" '.data.error | tostring | test($words)'
  else
    jq -e --arg words "$FOREIGN" '.ok == false and (.error | tostring | test($words))' <<<"$ANSWER"
  fi
}
has_no_mail_files() {
  ! getent passwd vmail && [ ! -e /etc/postfix/keel ] && [ ! -e /etc/dovecot ]
}

mail_refused() {
  must R1 "Turn off of the mail that is not installed" "it is off" "it is not" turns_off hosting.mail
  mkdir -p "${MAIN_CF%/*}"
  printf '%s\n' "myhostname = mail.example.org" "virtual_mailbox_domains = example.org" >"$MAIN_CF"
  cp "$MAIN_CF" out/main.cf
  packages >out/packages
  verdict R1 "the window of Turn on beside a foreign main.cf" "it refuses and names the file" \
    "it does not refuse, or says something else" window_refuses hosting.mail
  verdict R1 "Turn on beside a foreign main.cf" "refused over the file" \
    "taken, or refused for something else" refused_over_main_cf
  verdict R1 "the foreign main.cf" "not changed" "changed" cmp out/main.cf "$MAIN_CF"
  verdict R1 "the packages" "the same" "they differ" packages_are_the_same
  verdict R1 "the mail component after the refusal" "off" "it is not off" \
    eventually 30 shows_off hosting.mail
  verdict R1 "the files and the user of the mail" "none was made" "there are some" has_no_mail_files
  rm -rf "${MAIN_CF%/*}"
}

phase_before() {
  tools
  install_panel
  must P0 "the product dns enabled without its programs" "on, not finished" "it is not" \
    enable_without_programs dns
  verdict P0 "the server with the panel" "no program of hosting is installed" "one is" has_no_programs
  web_server
  ftp_server
  name_server
  mail_refused
}

create_admin() {
  local key
  key=$(journalctl -u keel.service --no-pager -o cat | grep -oE '/setup\?key=kok_[0-9a-f]{64}' \
    | tail -n 1 | sed 's/^.*key=//')
  [ -n "$key" ] || return 1
  jq -n --arg key "$key" --arg password "$STAND_PASSWORD" \
    '{key: $key, login: "root", password: $password}' \
    | curl -sS -k -H 'Content-Type: application/json' --data-binary @- \
      https://127.0.0.1:1500/api/v1/call/keel.setup.admin \
    | jq -e '.ok'
}

phase_admin() {
  must I0 "the first administrator for the screenshots" "created" "not created" create_admin \
    && must I2 "Turn off of FTP for the screenshots" "it is off" "it is not" turns_off hosting.ftp
}

ftp_is_on_again() {
  local answer
  answer=$(ctl keel.component.on 'ids=["hosting.ftp"]') || true
  log "keel.component.on hosting.ftp: $answer"
  jq -e '.data | has("changed") and (has("task") | not)' <<<"$answer" \
    && eventually 120 shows_on hosting.ftp
}

phase_mail() {
  verdict M0 "Turn on of the FTP server" "on with no task" "it is not" ftp_is_on_again
  offered_and_turned_on M1 hosting.mail
  verdict M1 "port 25" "SMTP greets" "it does not" eventually 60 greets 25 220
  verdict M1 "port 143" "IMAP greets" "it does not" eventually 60 greets 143 '* OK'
  stays_on M1 hosting.mail
  verdict M1 "port 80 after everything" "HTTP answers" "nothing answers" answers_http
  verdict M1 "port 21 after everything" "FTP greets" "it does not" greets 21 220
  verdict M1 "port 53 after everything" "BIND answers a query" "it does not" answers_dns
}

keep_journal() {
  journalctl --no-pager -b -u keel.service -u keel-privileged.service -u keel-software.service \
    -u nginx.service -u vsftpd.service -u postfix.service -u dovecot.service -u named.service \
    >"out/logs/turn-on-$phase-journal.log" 2>&1 || true
}
[ "${BASH_SOURCE[0]}" = "$0" ] || return 0
trap keep_journal EXIT
"phase_$phase" | tee -a out/results.txt
