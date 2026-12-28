#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: failures.sh <scenario>

Runs inside a throwaway Debian 13 machine as root, beside turn-on.sh, whose helpers it uses.
run.sh --failures boots one copy of a disk for every scenario, so that a scenario that fails
leaves the others alone.

panel: the disk of the others, a panel with demo alone.
web: on the disk of panel, the product panel is turned on; the disk of lock and network.
lock: FTP is turned on while another process holds the lock of dpkg.
network: the package mirror is cut while mail is downloaded.
kill-panel: the panel is killed with signal 9 while the product panel installs.
kill-agent: the agent is killed with signal 9 while the product dns installs.
foreign: the products are turned on beside a nginx and a BIND that keel did not configure.
ftp-off: a vsftpd.conf of somebody else is left alone and FTP that was turned off stays off.
stale-lists: the lists on the disk know PHP 8.4 and the refreshed ones bring PHP 8.5.
EOF
}

scenario=${1:-}
case "$scenario" in
  panel|web|lock|network|kill-panel|kill-agent|foreign|ftp-off|stale-lists) ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

# shellcheck source=hack/components-stand/turn-on.sh
. ./turn-on.sh before
export STAND_LOG=$PWD/out/logs/failures-$scenario.log

HOOK=/etc/apt/apt.conf.d/99stand-hold
LIMIT=/etc/apt/apt.conf.d/99stand-limit
HELD=/var/lib/stand/hold
PAUSED=/var/lib/stand/paused
LOCK_READY=/run/stand-lock-ready
LOCK_HELD=/run/stand-lock-held
APT_HISTORY=/var/log/apt/history.log
NGINX_CONF=/etc/nginx/nginx.conf
NAMED_CONF=/etc/bind/named.conf
VSFTPD_CONF=/etc/vsftpd.conf
REPOSITORY=/srv/stand-repo
HISTORY_MARK=0
HOLDER=

panel_back() { panel_is_new && answers keel.product.list; }
agent_pid() { systemctl show --value --property MainPID keel-privileged.service; }
agent_is_new() {
  local pid
  pid=$(agent_pid)
  [ "$pid" != 0 ] && [ "$pid" != "$1" ] && systemctl is-active --quiet keel-privileged.service
}

product_state() {
  ctl keel.product.list | jq -r --arg id "$1" '.data.data[] | select(.id == $id) | .state'
}
product_left_installing() {
  local state
  state=$(product_state "$1") || return 1
  log "product $1: $state"
  [ -n "$state" ] && [ "$state" != installing ]
}
product_is_off() {
  local state
  state=$(product_state "$1") || return 1
  [ "$state" = failed ] || [ "$state" = disabled ]
}
settled_product() {
  local component=$2
  eventually 180 product_is "$1" enabled && eventually 180 row_is "$component" '.id != null'
}

press_product() {
  PANEL_BEFORE=$(panel_pid)
  ANSWER=$(ctl keel.product.enable "id=$1") || true
  log "keel.product.enable $1: $ANSWER"
  TASK=$(jq -r '.data.task.id // empty' <<<"$ANSWER") || TASK=
}
has_task() { [ -n "$TASK" ]; }
product_turned_on() {
  press_product "$1"
  has_task && task_ends "done" && settled_product "$1" "$2"
}
product_completes() {
  eventually 180 answers keel.product.list || return 1
  press_product "$1"
  if has_task; then
    task_ends "done" || return 1
  else
    jq -e '.data.changed == false' <<<"$ANSWER" || return 1
  fi
  settled_product "$1" "$2"
}
component_completes() {
  if turn_on "$1"; then
    task_ends "done" || return 1
  else
    jq -e '.data | has("changed")' <<<"$ANSWER" || return 1
  fi
  eventually 180 shows_on "$1"
}
is_refused() {
  if has_task; then
    task_ends failed && ctl task.get "id=$TASK" \
      | jq -e --arg words "$1" '.data.error | tostring | test($words)'
  else
    jq -e --arg words "$1" '.ok == false and (.error | tostring | test($words))' <<<"$ANSWER"
  fi
}

mark_history() {
  HISTORY_MARK=0
  [ ! -f "$APT_HISTORY" ] || HISTORY_MARK=$(wc -l <"$APT_HISTORY")
}
new_history() { tail -n "+$((HISTORY_MARK + 1))" "$APT_HISTORY"; }
installed_once() {
  local history names
  history=$(new_history) || return 1
  log "$history"
  ! grep -q '^Reinstall:' <<<"$history" || return 1
  names=$(grep -E '^(Install|Upgrade):' <<<"$history" \
    | grep -oE '[a-z0-9][a-z0-9+.-]*:[a-z0-9]+ \(' | sort) || return 1
  [ -z "$(uniq -d <<<"$names")" ] && [ "$(grep -c "^$1:" <<<"$names")" = 1 ]
}
lacks() { ! is_installed "$1"; }
dpkg_is_whole() {
  local audit states
  audit=$(dpkg --audit) || return 1
  states=$(dpkg-query -W -f '${db:Status-Abbrev}|${Package}\n') || return 1
  log "$audit"
  [ -z "$audit" ] && ! grep -vE '^(ii |rc |un )' <<<"$states"
}

files_of() { find "$@" \( -type f -o -type l \) -print0 | sort -z | xargs -0 sha256sum; }
services_of() {
  systemctl show --property=Id,ActiveState,UnitFileState,MainPID,ActiveEnterTimestamp "$@"
}
is_as_before() {
  local before=$1
  shift
  diff "$before" <("$@")
}

hold_apt() {
  mkdir -p /var/lib/stand /usr/local/lib/stand
  printf '%s\n' '#!/bin/sh' "touch $PAUSED" "while [ -e $HELD ]; do sleep 0.2; done" \
    >/usr/local/lib/stand/hold.sh
  chmod 755 /usr/local/lib/stand/hold.sh
  rm -f "$PAUSED"
  : >"$HELD"
  printf 'DPkg::Pre-Invoke { "/usr/local/lib/stand/hold.sh"; };\n' >"$HOOK"
}
release_apt() { rm -f "$HELD" "$HOOK"; }
paused_or_over() { [ -e "$PAUSED" ] || task_is_over; }

take_lock() {
  rm -f "$LOCK_READY"
  : >"$LOCK_HELD"
  python3 -I - "$LOCK_READY" "$LOCK_HELD" >>"$STAND_LOG" 2>&1 <<'PY' &
import fcntl
import os
import sys
import time

held = []
for name in ("/var/lib/dpkg/lock-frontend", "/var/lib/dpkg/lock"):
    handle = open(name, "a")
    fcntl.lockf(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    held.append(handle)
open(sys.argv[1], "w").close()
while os.path.exists(sys.argv[2]):
    time.sleep(0.2)
PY
  HOLDER=$!
}
release_lock() {
  rm -f "$LOCK_HELD"
  wait "$HOLDER"
}
waits_or_refuses() {
  local told
  if ! has_task; then
    grep -E "process $HOLDER([^0-9]|$)" <<<"$ANSWER"
    return
  fi
  told=$(ctl task.get "id=$TASK") || return 1
  log "task.get: $told"
  jq -e --arg holder "process $HOLDER([^0-9]|$)" '
    (.data.state == "running" and (.data.logTail | join("\n") | test("Waiting for [^\n]*" + $holder)))
    or (.data.state == "failed" and (.data.error | tostring | test($holder)))' <<<"$told"
}
is_waiting() { has_task && ! task_is_over; }

scenario_panel() {
  run_fact cloud-init status --wait || true
  run_fact systemctl disable --now apt-daily.timer apt-daily-upgrade.timer
  tools
  run_fact apt-get install -y -q --no-install-recommends nftables
  install_panel
  run_fact apt-get clean
  ok B0 "the disk with a panel and demo alone" "prepared"
}

scenario_web() {
  must B1 "the disk with KeelPanel turned on" "prepared" "it could not be turned on" \
    product_turned_on panel hosting.site || return 1
  run_fact apt-get clean
}

scenario_lock() {
  must L1 "Turn off of FTP before the case" "it is off" "it is not" turns_off hosting.ftp || return 0
  mark_history
  take_lock
  must L1 "the lock of dpkg" "held by another process" "it is not" \
    eventually 30 test -e "$LOCK_READY" || return 0
  turn_on hosting.ftp || true
  verdict L1 "Turn on while dpkg is locked" "it waits or refuses and names the holder" \
    "it does neither, or names nobody" eventually 240 waits_or_refuses
  verdict L1 "vsftpd while the lock is held" "not installed" "installed" \
    lacks vsftpd
  if is_waiting; then
    verdict L1 "the row while it waits" "installing" "it is not" \
      row_is hosting.ftp '.state == "installing"'
    release_lock
    verdict L1 "the waiting task after the release" "it ends well" "it does not" task_ends "done"
  else
    release_lock
  fi
  verdict L1 "Turn on after the release" "FTP is on" "it is not" component_completes hosting.ftp
  verdict L1 "port 21" "FTP greets" "it does not" eventually 60 greets 21 220
  verdict L1 "the history of apt" "vsftpd was installed once" "not once" installed_once vsftpd
  verdict L1 "dpkg" "every package is whole" "something is left" dpkg_is_whole
}

cut_mirror() {
  nft -f - <<'NFT'
table inet stand {
  chain out {
    type filter hook output priority 0; policy accept;
    oifname != "lo" tcp dport { 80, 443 } reject with tcp reset
  }
}
NFT
}
reopen_mirror() {
  nft delete table inet stand
  rm -f "$LIMIT"
}
is_downloading() {
  [ -n "$(find /var/cache/apt/archives/partial -name '*.deb' -size +0 2>/dev/null)" ]
}
downloading_or_over() { is_downloading || task_is_over; }
says_why() {
  local page
  page=$(ctl keel.component.list) || return 1
  log "keel.component.list: $page"
  jq -e --arg id "$1" --arg task "$TASK" --arg words "$2" \
    '(.data.data[] | select(.id == $id) | .taskId == $task)
     and (.data.notice.text | test($words))' <<<"$page"
}

scenario_network() {
  must N1 "Turn off of mail before the case" "it is off" "it is not" \
    turns_off hosting.mail || return 0
  mark_history
  printf 'Acquire::http::Dl-Limit "100";\n' >"$LIMIT"
  must N1 "Turn on of mail" "a task" "there is none" turn_on hosting.mail || return 0
  eventually 600 downloading_or_over || true
  must N1 "the mirror" "cut in the middle of a download" "no download was caught" \
    is_downloading || return 0
  run_fact cut_mirror
  verdict N1 "the task with the mirror cut" "it fails" "it does not" task_ends failed
  verdict N1 "the row of mail" "it says the packages could not be downloaded" "it does not" \
    eventually 30 says_why hosting.mail "could not be downloaded"
  verdict N1 "the mail component" "off" "it is not off" eventually 30 shows_off hosting.mail
  verdict N1 "postfix" "not installed" "installed" lacks postfix
  run_fact reopen_mirror
  verdict N1 "Turn on after the mirror is back" "mail is on" "it is not" \
    component_completes hosting.mail
  verdict N1 "port 25" "SMTP greets" "it does not" eventually 60 greets 25 220
  verdict N1 "port 143" "IMAP greets" "it does not" eventually 60 greets 143 '* OK'
  verdict N1 "the history of apt" "postfix was installed once" "not once" installed_once postfix
  verdict N1 "dpkg" "every package is whole" "something is left" dpkg_is_whole
}

killed_while_installing() {
  local number=$1 product=$2 component=$3 package=$4 victim=$5 before
  mark_history
  hold_apt
  press_product "$product"
  must "$number" "Turn on of $product" "a task" "there is none" has_task || return 1
  eventually 600 paused_or_over || true
  must "$number" "the installation of $product" "stopped just before dpkg" "it was not caught" \
    test -e "$PAUSED" || return 1
  verdict "$number" "the row while it installs" "installing" "it is not" \
    product_is "$product" installing
  if [ "$victim" = panel ]; then
    PANEL_BEFORE=$(panel_pid)
    log "kill -9 $PANEL_BEFORE"
    kill -9 "$PANEL_BEFORE"
    must "$number" "the panel after kill -9" "up again" "it is not" \
      eventually 180 panel_back || return 1
  else
    before=$(agent_pid)
    log "kill -9 $before"
    kill -9 "$before"
    must "$number" "the agent after kill -9" "up again" "it is not" \
      eventually 180 agent_is_new "$before" || return 1
  fi
  release_apt
  must "$number" "the row after the $victim came back" "it left Installing" \
    "it is stuck in Installing" eventually 900 product_left_installing "$product" || return 1
  log "task.get: $(ctl task.get "id=$TASK")"
  log "the row says: $(product_state "$product")"
  verdict "$number" "a repeat of Turn on" "$product is on" "it does not complete" \
    product_completes "$product" "$component"
  verdict "$number" "the history of apt" "every package was installed once" "not once" \
    installed_once "$package"
  verdict "$number" "dpkg" "every package is whole" "something is left" dpkg_is_whole
}

scenario_kill_panel() {
  killed_while_installing K1 panel hosting.site nginx panel || return 0
  verdict K1 "port 80" "HTTP answers" "nothing answers" eventually 60 answers_http
  verdict K1 "the web server row" "on" "it is not" eventually 120 shows_on hosting.site
}

scenario_kill_agent() {
  killed_while_installing K2 dns dns bind9 agent || return 0
  verdict K2 "port 53" "BIND answers a query" "it does not" eventually 60 answers_dns
  verdict K2 "the dns row" "on" "it is not" eventually 120 shows_on dns
}

write_foreign_servers() {
  printf '%s\n' 'user www-data;' 'events {}' 'http {' \
    '  server { listen 80 default_server; return 200 "shop of somebody else\n"; }' '}' \
    >"$NGINX_CONF"
  printf '%s\n' 'options {' '  directory "/var/cache/bind";' '  recursion no;' \
    '  listen-on-v6 { none; };' '};' \
    'zone "example.org" { type primary; file "/etc/bind/db.example.org"; };' >"$NAMED_CONF"
  printf '%s\n' "\$TTL 300" \
    '@ IN SOA ns.example.org. root.example.org. 1 3600 600 86400 300' \
    '@ IN NS ns.example.org.' 'ns IN A 192.0.2.53' >/etc/bind/db.example.org
}
foreign_serve() {
  local page address
  page=$(curl -sS --max-time 5 http://127.0.0.1/) || return 1
  address=$(host -W 3 -t A ns.example.org 127.0.0.1) || return 1
  [ "$page" = "shop of somebody else" ] && grep -q 'has address 192[.]0[.]2[.]53$' <<<"$address"
}
window_of_product_refuses() {
  local answer
  answer=$(ctl keel.product.enable_preview "id=$1") || true
  log "keel.product.enable_preview $1: $answer"
  jq -e --arg words "$2" '.data.refused == true and (.data | tostring | test($words))' <<<"$answer"
}
refused_product() {
  local id=$1 component=$2 words=$3
  verdict X1 "the window of Turn on of $id" "it refuses and names the file" \
    "it does not refuse, or says something else" window_of_product_refuses "$id" "$words"
  press_product "$id"
  verdict X1 "Turn on of $id" "refused over the file" "taken, or refused for something else" \
    is_refused "$words"
  if [ "$(product_state "$id")" = enabled ]; then
    settled_product "$id" "$component" >>"$STAND_LOG" 2>&1 || true
  fi
  verdict X1 "the product $id" "off" "it is not off" eventually 60 product_is_off "$id"
  verdict X1 "the foreign files after $id" "unchanged" "changed" \
    is_as_before out/foreign.files files_of /etc/nginx /etc/bind
  verdict X1 "the foreign services after $id" "not restarted or stopped" "they were touched" \
    is_as_before out/foreign.services services_of nginx.service named.service
  verdict X1 "the foreign servers after $id" "they serve their own" "they do not" foreign_serve
  verdict X1 "the packages after $id" "the same" "they differ" packages_are_the_same
}

scenario_foreign() {
  run_fact apt-get update -q
  run_fact apt-get install -y -q nginx bind9 bind9-host
  write_foreign_servers
  run_fact systemctl restart nginx.service named.service
  must X1 "the foreign nginx and BIND" "they serve their own" "they do not" \
    eventually 60 foreign_serve || return 0
  log "$(dpkg-query -W -f '${Package} ${db:Status-Status}\n' 'bind9*' nginx)"
  files_of /etc/nginx /etc/bind >out/foreign.files
  services_of nginx.service named.service >out/foreign.services
  packages >out/packages
  refused_product panel hosting.site 'nginx[.]conf'
  refused_product dns dns 'named[.]conf'
}

product_turned_off() {
  local answer
  PANEL_BEFORE=$(panel_pid)
  answer=$(ctl keel.product.disable "id=$1") || true
  log "keel.product.disable $1: $answer"
  jq -e '.data.changed' <<<"$answer" && eventually 180 product_is_after_restart "$1" disabled
}
panel_restarts() {
  PANEL_BEFORE=$(panel_pid)
  systemctl restart keel.service && eventually 180 panel_back \
    && eventually 120 row_is hosting.ftp '.id != null'
}
vsftpd_stays_stopped() {
  ! systemctl is-active --quiet vsftpd.service && ! systemctl is-enabled --quiet vsftpd.service
}
nothing_on_port_21() {
  local listening
  listening=$(ss -Hltn 'sport = :21') || return 1
  [ -z "$listening" ]
}

scenario_ftp_off() {
  run_fact apt-get update -q
  run_fact apt-get install -y -q vsftpd
  printf '%s\n' 'listen=YES' 'listen_ipv6=NO' 'anonymous_enable=NO' 'local_enable=YES' \
    'ftpd_banner=somebody else' 'secure_chroot_dir=/var/run/vsftpd/empty' >"$VSFTPD_CONF"
  run_fact systemctl restart vsftpd.service
  must O1 "the foreign vsftpd" "it greets with its own words" "it does not" \
    eventually 60 greets 21 '220 somebody else' || return 0
  files_of "$VSFTPD_CONF" >out/vsftpd.files
  services_of vsftpd.service >out/vsftpd.services
  must O1 "Turn on of KeelPanel beside the foreign vsftpd" "it ends well" "it does not" \
    product_turned_on panel hosting.site || return 0
  verdict O1 "the foreign vsftpd.conf after KeelPanel" "unchanged" "changed" \
    is_as_before out/vsftpd.files files_of "$VSFTPD_CONF"
  verdict O1 "the foreign vsftpd after KeelPanel" "not restarted or stopped" "it was touched" \
    is_as_before out/vsftpd.services services_of vsftpd.service
  verdict O1 "the FTP programs of keel" "not installed" "installed" \
    lacks libpam-pwdfile
  must O1 "Turn off of FTP" "it is off" "it is not" turns_off hosting.ftp || return 0
  must O1 "KeelPanel turned off" "it is off after a restart" "it is not" \
    product_turned_off panel || return 0
  must O1 "KeelPanel turned on again" "it ends well" "it does not" \
    product_turned_on panel hosting.site || return 0
  must O1 "a restart of the panel" "it answers again" "it does not" panel_restarts || return 0
  verdict O1 "FTP after all of it" "still off" "it is not off" \
    row_is hosting.ftp '.state == "off"'
  verdict O1 "vsftpd after all of it" "stopped and not enabled" "it runs or starts at boot" \
    vsftpd_stays_stopped
  verdict O1 "port 21" "nothing listens" "something does" nothing_on_port_21
  verdict O1 "the foreign vsftpd.conf after all of it" "unchanged" "changed" \
    is_as_before out/vsftpd.files files_of "$VSFTPD_CONF"
}

add_package() {
  local name=$1 version=$2 depends=$3 work deb
  work=$(mktemp -d)
  chmod 755 "$work"
  mkdir "$work/DEBIAN"
  {
    printf 'Package: %s\nVersion: %s\nArchitecture: all\n' "$name" "$version"
    printf 'Maintainer: stand <stand@example.org>\nDescription: stands for a newer PHP\n'
    [ -z "$depends" ] || printf 'Depends: %s\n' "$depends"
  } >"$work/DEBIAN/control"
  deb=$REPOSITORY/$name.deb
  run_fact dpkg-deb --build --root-owner-group "$work" "$deb"
  {
    cat "$work/DEBIAN/control"
    printf 'Filename: ./%s.deb\nSize: %s\n' "$name" "$(stat -c %s "$deb")"
    printf 'SHA256: %s\n\n' "$(sha256sum "$deb" | cut -d' ' -f1)"
  } >>"$REPOSITORY/Packages"
}
publish_newer_php() {
  mkdir -p "$REPOSITORY"
  : >"$REPOSITORY/Packages"
  add_package php-fpm 2:8.5+99 php8.5-fpm
  add_package php8.5-fpm 8.5.0-1 ''
  {
    printf 'Date: %s\nSHA256:\n' "$(date -Ru)"
    printf ' %s %s Packages\n' "$(sha256sum "$REPOSITORY/Packages" | cut -d' ' -f1)" \
      "$(stat -c %s "$REPOSITORY/Packages")"
  } >"$REPOSITORY/Release"
  printf 'deb [trusted=yes] file:%s ./\n' "$REPOSITORY" >/etc/apt/sources.list.d/stand-php.list
}
lists_say() {
  local shown
  shown=$(apt-cache show --no-all-versions php-fpm) || return 1
  log "$shown"
  grep -q "^Depends: $1" <<<"$shown"
}

scenario_stale_lists() {
  publish_newer_php
  must S1 "the lists on the disk" "they still take php-fpm for PHP 8.4" "they do not" \
    lists_say php8.4-fpm || return 0
  packages >out/packages
  mark_history
  press_product panel
  verdict S1 "Turn on of KeelPanel" "refused over the PHP version" \
    "taken, or refused for something else" is_refused 'php8[.]5-fpm'
  verdict S1 "the lists" "the task refreshed them, and they bring PHP 8.5" "they do not" \
    lists_say php8.5-fpm
  new_history >>"$STAND_LOG" || true
  verdict S1 "the packages" "none was installed before the refusal" "packages were installed" \
    packages_are_the_same
  verdict S1 "the product panel" "off" "it is not off" eventually 60 product_is_off panel
}

run_scenario() {
  if [ "$scenario" != panel ] && ! eventually 180 answers keel.product.list; then
    fail E0 "the panel after the boot of $scenario" "it does not answer"
    return 1
  fi
  "scenario_${scenario//-/_}"
}

keep_evidence() {
  release_apt
  rm -f "$LOCK_HELD"
  journalctl --no-pager -b -u keel.service -u keel-privileged.service -u keel-software.service \
    -u nginx.service -u vsftpd.service -u postfix.service -u dovecot.service -u named.service \
    >"out/logs/failures-$scenario-journal.log" 2>&1 || true
  cp "$APT_HISTORY" "out/logs/failures-$scenario-apt-history.log" 2>/dev/null || true
}
trap keep_evidence EXIT
run_scenario | tee -a out/results.txt
