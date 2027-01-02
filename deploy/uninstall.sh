#!/usr/bin/env bash
set -Eeuo pipefail

OPT=/opt/keel
ETC=/etc/keel
LIB=/var/lib/keel
SOFTWARE=/var/lib/keel-software
SCHEDULE=/var/lib/keel-schedule
AGENT=/var/lib/keel-agent
NODE_STATE=/var/lib/keel-link
NODE_CONFIG=$ETC/node.yaml
NODE_CHECK_LIMIT=60
RUN=/run/keel
UNIT_DIR=/etc/systemd/system
UNITS=(keel.service keel-privileged.service keel-link.service keel-update.path keel-update.service keel-vm-guests.service)
UNIT_DROP_IN_DIR=$UNIT_DIR/keel.service.d
UNIT_DROP_INS=(keel-panel.conf)
NODE_DROP_IN_DIR=$UNIT_DIR/keel-privileged.service.d
NODE_DROP_IN=$NODE_DROP_IN_DIR/keel-node.conf
GUESTS_DROP_IN_DIR=$UNIT_DIR/keel-vm-guests.service.d
GUESTS_DROP_IN=$GUESTS_DROP_IN_DIR/keel-vm-storages.conf
CONTAINER_UNITS=(keel-containers.service keel-podman.service keel-containers.slice)
MAIL_UNITS=(keel-mail-filter.service)
MAIL_FILTER_FILES=(/etc/keel-mail-filter /var/lib/keel-mail-filter)
MAIL_FILTER_USER=keel-mail-filter
MAIL_KEYS=/var/lib/keel-panel-dkim
MASTER_CF=/etc/postfix/master.cf
MAIL_PROGRAMS_READY=/etc/postfix/keel/submission-ready
WEBMAIL_UNITS=(keel-webmail.service keel-webmail-submit.socket keel-webmail-submit.service)
WEBMAIL_DROP_IN=/etc/dovecot/conf.d/91-keel-panel-webmail.conf
WEBMAIL_FILES=(/etc/tmpfiles.d/keel-webmail.conf /run/keel-webmail /run/keel-mail /etc/keel-webmail)
WEBMAIL_LIB=/var/lib/keel-webmail
WEBMAIL_USER=keel-webmail
ACCESS_RULES=/etc/ssh/sshd_config.d/keel-panel-access.conf
ACCESS_RULES_SUMS=(db24e584b48582e81be1b43b1f619f7359023bf86c475905868c13f420cfa5b5)
ACCESS_LIB=/var/lib/keel-access
ACCESS_KEYS=/var/lib/keel-access/keys
ACCESS_ROOTS=/var/lib/keel-access/roots
ACCESS_LIMITS=keel.conf
ACCESS_GROUPS=(keel-panel-clients keel-panel-shell)
CONTAINER_SLICE=keel-containers.slice
CONTAINER_PARENT_SLICE=keel.slice
CONTAINER_CGROUP=/sys/fs/cgroup/keel.slice/keel-containers.slice
CONTAINER_TABLE=keel_containers
CONTAINER_LIB=/var/lib/keel-containers
CONTAINER_NAMES=/etc/containers/containers.conf.d/10-keel.conf
GUARD_UNITS=(keel-guard.service)
GUARD_TABLE=keel_guard
GUARD_LIB=/var/lib/keel-guard
GUARD_LINKS=(current next asked)
SOCKETS=("$RUN/agent.sock" "$RUN/core.sock")
JOBS='keel-job-*.service'
JOBS_DROP_IN_DIR=/run/systemd/system/keel-job-.service.d
TASK_LIMITS_DIR=$UNIT_DIR/keel-panel-.slice.d
TASK_LIMITS=$TASK_LIMITS_DIR/limits.conf
TASK_JOURNAL=/etc/systemd/journald@keel-tasks.conf
TASK_JOURNAL_UNITS=(systemd-journald@keel-tasks.service systemd-journald@keel-tasks.socket systemd-journald-varlink@keel-tasks.socket)
TASK_LOGS=(/var/log/journal/*.keel-tasks /run/log/journal/*.keel-tasks)
AGENT_RUN=/run/keel-agent
LINK=/usr/local/bin/keel
PG_SOCKET_DIR=/run/postgresql
MOUNTS=/proc/self/mountinfo
LINGER=/var/lib/systemd/linger

purge=0
keep_backups=0
with_machines=0
is_node=0
yes=0
step="parsing the arguments"
container_leftovers=()
guard_leftovers=()

usage() {
  cat <<EOF
usage: uninstall.sh [--purge [--keep-backups]] [--with-machines] [--yes]

Without --purge: stops and disables keel.service, keel-privileged.service,
keel-link.service, keel-update.path, keel-update.service and keel-vm-guests.service, ends the jobs
of the host agent that run ($JOBS), removes the units, the drop-in
$UNIT_DROP_IN_DIR/keel-panel.conf of the panel, the drop-in
$NODE_DROP_IN of a node, the drop-in
$GUESTS_DROP_IN of the machines, the drop-in of
the jobs, the limits of the tasks the accounts run by the clock ($TASK_LIMITS
and $TASK_JOURNAL), the sockets $RUN/agent.sock and $RUN/core.sock they left
behind, $LINK and $OPT.
The configuration in $ETC (config.yaml and the host agent policy agent.yaml),
the data in $LIB, the records of the software jobs in $SOFTWARE,
the tasks the accounts run by the clock in $SCHEDULE, the journal keel-tasks of their output,
the key of the host agent and the records of its other jobs in
$AGENT, the key of a node in $NODE_STATE, the unix user keel and the
Postgres database keel stay in place.

On a server prepared by keel containers setup it also stops the containers keel
runs and removes ${CONTAINER_UNITS[*]}
and, last, the nftables table $CONTAINER_TABLE. The containers, their images and
volumes, $CONTAINER_LIB and the container engine stay with and
without --purge; the commands that remove them are printed at the end.
$CONTAINER_NAMES stays as well: it names the port of
the name server of Podman, and the containers left depend on it.

The firewall of keel is turned off with and without --purge: ${GUARD_UNITS[*]}
and the nftables table $GUARD_TABLE go, and the ports it closed are open again.
Without --purge the versions of its rules stay in $GUARD_LIB, and none
of them is in force any more: keel installed again starts with the firewall off.

On a server with the mail of the panel it takes the signer, the services on the
ports 465 and 587 and that of the mail client out of /etc/postfix/master.cf, reloads
postfix and removes ${MAIL_UNITS[*]} and ${MAIL_FILTER_FILES[*]}.
The mail of the programs of the server goes on unsigned, and letters still arrive. Mail
programs read the mailboxes and send nothing any more, since nobody would check their
From or count their recipients. The packages, rspamd among them, stay, rspamd.service stays masked when
keel masked it, and the keys in $MAIL_KEYS go with --purge alone.

The client that shows the mailboxes in the browser goes too: $WEBMAIL_DROP_IN
first, with a restart of dovecot, then ${WEBMAIL_UNITS[*]} and
${WEBMAIL_FILES[*]}.
Mail programs read the mailboxes as before. The sessions of the browsers in $WEBMAIL_LIB
go with --purge alone.

On a server prepared by keel panel setup ssh the rules of sshd in
$ACCESS_RULES and the groups
${ACCESS_GROUPS[*]} stay without --purge: the accounts of the
sites go on without a password and without the keys in their own directories. The keys
keel has written to $ACCESS_KEYS stay in force too: an account
without a shell reaches its files by them until the server restarts. With --purge the
keys go first and the sessions opened by them end, then go the directories those
accounts saw, the limits of their sessions, the rules and the groups, and those
accounts log in the way the rest of sshd_config allows. sshd reads its files again when
that closes none of its addresses and does not shut out root who runs this over SSH.
Rules with the lines of somebody else in them are kept beside under a name sshd does
not read.

With --purge: also removes $ETC, $LIB, $SOFTWARE, $SCHEDULE, $GUARD_LIB,
$AGENT, $NODE_STATE, $RUN, $AGENT_RUN, $MAIL_KEYS,
$WEBMAIL_LIB, the journal keel-tasks with the output of the tasks of the accounts,
the unix users and groups keel, $MAIL_FILTER_USER and $WEBMAIL_USER, and drops the
database keel and the role keel from the Postgres server on $PG_SOCKET_DIR.
The Postgres server itself is left installed. The backup archives under
$LIB/backups go with $LIB; take one with "keel backup --with-secret-key"
and copy it elsewhere first, or pass --keep-backups to leave $LIB/backups
in place.

On a node of a panel elsewhere, a server with $NODE_CONFIG
and no $ETC/config.yaml, it asks
keel agent check --stage empty first and stops when a product keeps something here
or the check does not answer. --with-machines goes on without asking: what the
products keep stays on the server and no panel manages it any more. --purge removes
the key of the node, and the server comes back only by a new invitation. The node
stays in the list of the panel until it is removed there. No database is dropped.

  --purge         remove the data as well
  --keep-backups  with --purge, keep $LIB/backups and remove the rest of $LIB
  --with-machines on a node, go on although a product keeps something here
  --yes           do not ask for confirmation
  -h, --help      print this text

Run as root.
EOF
}

say() {
  printf '%s\n' "$*"
}

begin() {
  step=$1
  say "==> $step"
}

fail() {
  say "uninstall.sh: $1" >&2
  exit 1
}

on_error() {
  local code=$?
  trap - ERR
  if [ "$BASH_SUBSHELL" -eq 0 ]; then
    say "uninstall.sh: failed during: $step (exit $code)" >&2
  fi
  exit "$code"
}

parse_args() {
  while [ $# -gt 0 ]; do
    case $1 in
      --purge) purge=1; shift ;;
      --keep-backups) keep_backups=1; shift ;;
      --with-machines) with_machines=1; shift ;;
      --yes|-y) yes=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) usage >&2; fail "unknown argument: $1" ;;
    esac
  done
}

has_systemd() {
  [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1
}

has_table() {
  command -v nft >/dev/null 2>&1 && nft list table inet "$CONTAINER_TABLE" >/dev/null 2>&1
}

has_containers_setup() {
  local unit
  for unit in keel-podman.service keel-containers.service; do
    if has_systemd && systemctl is-enabled --quiet "$unit" 2>/dev/null; then
      return 0
    fi
  done
  [ -f "$UNIT_DIR/$CONTAINER_SLICE" ] || has_table
}

guard_table() {
  local tables
  if ! command -v nft >/dev/null 2>&1; then
    say missing
  elif ! tables=$(nft list tables inet); then
    say unknown
  elif grep -qxF "table inet $GUARD_TABLE" <<<"$tables"; then
    say loaded
  else
    say absent
  fi
}

has_guard() {
  local link
  for link in "${GUARD_LINKS[@]}"; do
    if [ -L "$GUARD_LIB/$link" ] || [ -e "$GUARD_LIB/$link" ]; then
      return 0
    fi
  done
  [ "$(guard_table 2>/dev/null)" = loaded ]
}

find_node() {
  if [ -e "$NODE_CONFIG" ] && [ ! -e "$ETC/config.yaml" ]; then
    is_node=1
  elif [ "$with_machines" -eq 1 ]; then
    say "this server is not a node of a panel, so --with-machines changes nothing"
  fi
}

check_node_empty() {
  [ "$is_node" -eq 1 ] || return 0
  if [ "$with_machines" -eq 1 ]; then
    say "warning: what the products keep on this node is not looked at; it stays here and no panel manages it any more" >&2
    return
  fi
  begin "checking that no product keeps anything on this node"
  if [ ! -x "$OPT/bin/current" ]; then
    fail "there is no keel at $OPT/bin/current to ask whether this node is empty; pass --with-machines to go on all the same. Nothing was changed"
  fi
  local code=0
  timeout "$NODE_CHECK_LIMIT" "$OPT/bin/current" agent check --stage empty </dev/null || code=$?
  case $code in
    0) ;;
    1) fail "this node is not empty, or a product cannot tell; the lines above say why. Move or remove what is there in the panel first, or pass --with-machines to leave it here without a panel. Nothing was changed" ;;
    *) fail "keel agent check did not answer (exit $code), so it is not known whether this node is empty; pass --with-machines to go on all the same. Nothing was changed" ;;
  esac
}

confirm() {
  say ""
  if [ "$purge" -eq 1 ]; then
    say "This removes keel from $(hostname) together with its data:"
    say "  ${UNITS[*]}, $LINK, $OPT, $ETC, $LIB, $SOFTWARE, $SCHEDULE, $GUARD_LIB, $AGENT, $NODE_STATE, $RUN, $AGENT_RUN,"
    say "  the unix user and group keel, the database keel and the role keel."
    if [ "$keep_backups" -eq 1 ]; then
      say "  $LIB/backups is kept."
    else
      say "  The backup archives under $LIB/backups go with it."
    fi
  else
    say "This removes the keel units and binary from $(hostname):"
    say "  ${UNITS[*]}, $LINK, $OPT."
    say "  $ETC, $LIB, $SOFTWARE, $SCHEDULE, $AGENT, the unix user keel and the database keel stay in place."
  fi
  if has_containers_setup; then
    say "  The containers keel runs are stopped; they, their images and volumes stay."
  fi
  if has_guard; then
    say "  The firewall of keel is turned off: the ports it closed are open again."
  fi
  if names_mail_filter; then
    say "  The mail the programs of this server send is not signed any more."
  fi
  if [ -e "$WEBMAIL_DROP_IN" ]; then
    say "  The mailboxes do not open in the browser any more; dovecot is restarted once."
  fi
  if [ -e "$ACCESS_RULES" ] && [ "$purge" -eq 1 ]; then
    say "  The rules of keel for SSH go: the accounts of the sites log in the way the rest of sshd_config allows, by the keys in their own directories too."
  fi
  if [ "$is_node" -eq 1 ] && [ "$purge" -eq 1 ]; then
    say "  This server is a node, and its key goes too: it comes back only by a new invitation of the panel. No database is dropped on a node."
  fi
  say "  The jobs of the host agent that run ($JOBS) end."
  say ""
  if [ "$yes" -eq 1 ]; then
    return
  fi
  if [ ! -t 0 ]; then
    fail "stdin is not a terminal; pass --yes to confirm"
  fi
  local answer
  read -r -p 'Type "yes" to continue: ' answer
  if [ "$answer" != "yes" ]; then
    fail "cancelled"
  fi
}

remove_service() {
  begin "stopping and disabling ${UNITS[*]}"
  local unit
  if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
    for unit in "${UNITS[@]}"; do
      if systemctl list-unit-files "$unit" --no-legend 2>/dev/null | grep -q "^$unit"; then
        systemctl stop "$unit" || true
        systemctl disable "$unit" 2>/dev/null || true
      else
        say "$unit is not installed"
      fi
    done
    systemctl stop "$JOBS" || true
    systemctl stop "${TASK_JOURNAL_UNITS[@]}" 2>/dev/null || true
  else
    say "systemd is not running; the unit files are removed without stopping anything"
  fi
  for unit in "${UNITS[@]}"; do
    if [ -f "$UNIT_DIR/$unit" ]; then
      rm -f "$UNIT_DIR/$unit"
      say "removed $UNIT_DIR/$unit"
    fi
  done
  local drop_in
  for drop_in in "${UNIT_DROP_INS[@]}"; do
    if [ -f "$UNIT_DROP_IN_DIR/$drop_in" ]; then
      rm -f "$UNIT_DROP_IN_DIR/$drop_in"
      say "removed $UNIT_DROP_IN_DIR/$drop_in"
    fi
  done
  if [ -d "$UNIT_DROP_IN_DIR" ] && rmdir "$UNIT_DROP_IN_DIR" 2>/dev/null; then
    say "removed $UNIT_DROP_IN_DIR"
  fi
  if [ -f "$NODE_DROP_IN" ]; then
    rm -f "$NODE_DROP_IN"
    rmdir "$NODE_DROP_IN_DIR" 2>/dev/null || true
    say "removed $NODE_DROP_IN"
  fi
  if [ -f "$GUESTS_DROP_IN" ]; then
    rm -f "$GUESTS_DROP_IN"
    rmdir "$GUESTS_DROP_IN_DIR" 2>/dev/null || true
    say "removed $GUESTS_DROP_IN"
  fi
  if [ -e "$JOBS_DROP_IN_DIR" ]; then
    rm -rf "$JOBS_DROP_IN_DIR"
    say "removed $JOBS_DROP_IN_DIR"
  fi
  local limits
  for limits in "$TASK_LIMITS" "$TASK_JOURNAL"; do
    if [ -f "$limits" ]; then
      rm -f "$limits"
      say "removed $limits"
    fi
  done
  rmdir "$TASK_LIMITS_DIR" 2>/dev/null || true
  if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload || true
  fi
  local socket
  for socket in "${SOCKETS[@]}"; do
    if [ -S "$socket" ] || [ -e "$socket" ]; then
      rm -f "$socket"
      say "removed $socket"
    fi
  done
}

engine_answers() {
  case $1 in
    docker) command -v docker >/dev/null 2>&1 && has_systemd && systemctl is-active --quiet docker.service ;;
    podman) command -v podman >/dev/null 2>&1 ;;
  esac
}

containers_of() {
  local engine=$1 ids id parent
  shift
  ids=$("$engine" ps --quiet --no-trunc "$@") || return 1
  for id in $ids; do
    parent=$("$engine" inspect --type container --format '{{.HostConfig.CgroupParent}}' "$id") || return 1
    if [ "$parent" = "$CONTAINER_SLICE" ]; then
      printf '%s\n' "$id"
    fi
  done
}

note_leftovers() {
  local engine=$1 format found line
  shift
  format='container rm {{.Name}}{{println}}image rm {{.Image}}{{println}}{{range .Mounts}}{{if eq .Type "volume"}}volume rm {{.Name}}{{println}}{{end}}{{end}}'
  if ! found=$("$engine" inspect --type container --format "$format" "$@"); then
    container_leftovers+=("$engine ps --all")
    return
  fi
  while read -r line; do
    container_leftovers+=("$engine $line")
  done < <(sed -E 's|^container rm /|container rm |; /^$/d' <<<"$found" | sort -u)
}

stop_containers_of() {
  local engine=$1 listed
  local -a ids=()
  if ! engine_answers "$engine"; then
    return
  fi
  if ! listed=$(containers_of "$engine" --all); then
    say "$engine does not list its containers"
    return
  fi
  if [ -z "$listed" ]; then
    return
  fi
  mapfile -t ids <<<"$listed"
  note_leftovers "$engine" "${ids[@]}"
  say "stopping ${#ids[@]} containers of keel in $engine"
  "$engine" stop "${ids[@]}" >/dev/null || say "$engine did not stop every container"
}

containers_still_run() {
  local engine listed
  if [ -e "$CONTAINER_CGROUP/cgroup.events" ] && ! grep -qx 'populated 0' "$CONTAINER_CGROUP/cgroup.events"; then
    return 0
  fi
  for engine in docker podman; do
    if engine_answers "$engine"; then
      if ! listed=$(containers_of "$engine") || [ -n "$listed" ]; then
        return 0
      fi
    fi
  done
  return 1
}

stop_unit() {
  if has_systemd; then
    systemctl stop "$1" 2>/dev/null || true
    systemctl disable "$1" 2>/dev/null || true
  fi
}

remove_container_units() {
  local unit
  for unit in "${CONTAINER_UNITS[@]}"; do
    if [ -f "$UNIT_DIR/$unit" ]; then
      rm -f "$UNIT_DIR/$unit"
      say "removed $UNIT_DIR/$unit"
    fi
  done
  if has_systemd; then
    systemctl daemon-reload || true
  fi
}

remove_containers_setup() {
  local engine
  begin "stopping the containers of keel"
  stop_unit keel-containers.service
  for engine in docker podman; do
    stop_containers_of "$engine"
  done
  stop_unit keel-podman.service
  stop_unit "$CONTAINER_SLICE"
  remove_container_units
  if ! containers_still_run; then
    stop_unit "$CONTAINER_PARENT_SLICE"
  fi
  if ! has_table; then
    return
  fi
  if containers_still_run; then
    say "a container of keel may still run, so the nftables table $CONTAINER_TABLE, which closes its ports, stays"
    container_leftovers+=("nft delete table inet $CONTAINER_TABLE")
  elif nft delete table inet "$CONTAINER_TABLE"; then
    say "removed the nftables table $CONTAINER_TABLE"
  else
    say "the nftables table $CONTAINER_TABLE is not removed"
    container_leftovers+=("nft delete table inet $CONTAINER_TABLE")
  fi
}

has_mail_filter() {
  local path
  for path in "${MAIL_FILTER_FILES[@]}" "$UNIT_DIR/${MAIL_UNITS[0]}"; do
    if [ -e "$path" ]; then
      return 0
    fi
  done
  return 1
}

names_mail_filter() {
  local text
  [ -e "$MASTER_CF" ] || return 1
  text=$(sed '/^[[:space:]]*#/d' "$MASTER_CF") || return 0
  grep -qE 'keel-cleanup|keel-submit|keel-mail-filter' <<<"$text"
}

mail_programs() {
  local service name
  for service in submissions/inet submission/inet keel-webmail/unix; do
    name=${service%/*}
    if [ "$(postconf -P "$service/syslog_name" 2>/dev/null)" = "$service/syslog_name = postfix/keel-${name#keel-}" ]; then
      printf '%s\n' "$service"
    fi
  done
  postconf -M keel-submit-cleanup/unix 2>/dev/null | sed -nE 's#^keel-submit-cleanup .*#keel-submit-cleanup/unix#p'
}

mail_settings() {
  local main named
  main=$(postconf -h cleanup_service_name) || return 1
  named=$(postconf -P '*/*/cleanup_service_name') || return 1
  named=$(sed -nE 's/^([^ ]+) = keel-cleanup$/\1/p' <<<"$named")
  if [ "$main" = keel-cleanup ] || [ -n "$(sed '/^pickup\//d' <<<"$named")" ]; then
    return 1
  fi
  printf '%s\n' "$named"
  postconf -M keel-cleanup/unix | sed -nE 's/^keel-cleanup .*/keel-cleanup/p'
}

unwire_mail() {
  local setting settings service
  if names_mail_filter; then
    for service in $(mail_programs); do
      postconf -M -X "$service" || return 1
      say "took the service $service out of $MASTER_CF"
    done
    rm -f "$MAIL_PROGRAMS_READY"
    settings=$(mail_settings) || return 1
    for setting in $settings; do
      if [ "$setting" = keel-cleanup ]; then
        postconf -M -X keel-cleanup/unix || return 1
      else
        postconf -P -X "$setting" || return 1
      fi
    done
    if names_mail_filter; then
      return 1
    fi
    postfix check || return 1
  fi
  if has_systemd && systemctl is-active --quiet postfix.service; then
    systemctl reload postfix.service || return 1
  elif postfix status >/dev/null 2>&1; then
    postfix reload || return 1
  fi
}

remove_mail_filter() {
  local path
  if ! has_mail_filter; then
    return
  fi
  begin "removing the signer of the mail"
  if ! unwire_mail; then
    say "postfix may still use the signer, so ${MAIL_UNITS[*]} and ${MAIL_FILTER_FILES[*]} stay. See that main.cf and $MASTER_CF name keel-cleanup no more, neither as cleanup_service_name nor as a service, that no service of $MASTER_CF names keel-submit or a file of keel-mail-filter, and that postfix reload ends well, and run this script again" >&2
    return
  fi
  stop_unit "${MAIL_UNITS[0]}"
  for path in "$UNIT_DIR/${MAIL_UNITS[0]}" "${MAIL_FILTER_FILES[@]}"; do
    if [ -e "$path" ]; then
      rm -rf "$path"
      say "removed $path"
    fi
  done
  if has_systemd; then
    systemctl daemon-reload || true
    if [ "$(systemctl is-enabled rspamd.service 2>/dev/null)" = masked ]; then
      say "rspamd.service stays masked; systemctl unmask rspamd.service gives it back"
    fi
  fi
}

remove_webmail() {
  local path unit left=()
  for path in "$WEBMAIL_DROP_IN" "${WEBMAIL_UNITS[@]/#/$UNIT_DIR/}" "${WEBMAIL_FILES[@]}"; do
    if [ -e "$path" ]; then
      left+=("$path")
    fi
  done
  if [ "${#left[@]}" -eq 0 ]; then
    return
  fi
  begin "removing the mail client of the browser"
  if [ -e "$WEBMAIL_DROP_IN" ]; then
    rm -f "$WEBMAIL_DROP_IN"
    say "removed $WEBMAIL_DROP_IN"
    if has_systemd && systemctl is-active --quiet dovecot.service && ! systemctl restart dovecot.service; then
      say "dovecot has not come back after its restart; journalctl -u dovecot.service says why" >&2
    fi
  fi
  for unit in "${WEBMAIL_UNITS[@]}"; do
    stop_unit "$unit"
  done
  for path in "${left[@]}"; do
    if [ -e "$path" ]; then
      rm -rf "$path"
      say "removed $path"
    fi
  done
  if has_systemd; then
    systemctl daemon-reload || true
  fi
}

remove_webmail_data() {
  if [ -e "$WEBMAIL_LIB" ]; then
    begin "removing the sessions of the mail client"
    rm -rf "$WEBMAIL_LIB"
    say "removed $WEBMAIL_LIB"
  fi
  if getent passwd "$WEBMAIL_USER" >/dev/null; then
    userdel "$WEBMAIL_USER"
    say "removed the user $WEBMAIL_USER"
  fi
}

remove_mail_keys() {
  if [ -e "$MAIL_KEYS" ]; then
    begin "removing the keys that signed the mail"
    rm -rf "$MAIL_KEYS"
    say "removed $MAIL_KEYS"
  fi
  if getent passwd "$MAIL_FILTER_USER" >/dev/null && ! has_mail_filter; then
    userdel "$MAIL_FILTER_USER"
    say "removed the user $MAIL_FILTER_USER"
  fi
}

listeners_of_sshd() {
  ss -H -l -t -n -p --cgroup | grep -F "pid=$(systemctl show --property=MainPID --value ssh.service)," || true
}

addresses_in() {
  awk '{ for (i = 1; i <= NF; i++) if ($i ~ /:/) { print $i; break } }' | sed 's/^\*:\(.*\)$/0.0.0.0:\1\n[::]:\1/'
}

addresses_in_the_files_of_sshd() {
  sshd -T -C user=root,host=192.0.2.1,addr=192.0.2.1,laddr=192.0.2.2,lport=22 | sed -n 's/^listenaddress //p'
}

way_to_reread_sshd() {
  local own
  if systemctl is-active --quiet ssh.socket; then
    echo stop
    return
  fi
  own=cgroup:$(systemctl show --property=ControlGroup --value ssh.service)
  if [ -n "$(listeners_of_sshd | grep -vF "$own")" ]; then
    echo restart
  else
    echo reload
  fi
}

is_free_for_sshd() {
  local host=${1%:*} port=${1##*:} other
  case $1 in
    *[%\ ]*) return 1 ;;
  esac
  while read -r other; do
    if [ "${other##*:}" != "$port" ]; then
      continue
    fi
    other=${other%:*}
    case "$host ${other%%\%*}" in
      "0.0.0.0 "*|"[::] "*|*" 0.0.0.0"|*" [::]"|"$host $host") return 1 ;;
    esac
  done <<<"$2"
  host=${host#\[}
  host=${host%\]}
  case $host in
    0.0.0.0|::) return 0 ;;
    *) [[ $(ip -o route get "$host" 2>/dev/null) == local* ]] ;;
  esac
}

what_sshd_would_lose() {
  local all pid own others named address any opened=
  if ! all=$(ss -H -l -t -n -p --cgroup) || ! pid=$(systemctl show --property=MainPID --value ssh.service); then
    echo "ss or systemctl does not say where it listens"
    return
  fi
  own=$(grep -F "pid=$pid," <<<"$all" || true)
  others=$(grep -vF "pid=$pid," <<<"$all" | addresses_in || true)
  if [ -z "$own" ]; then
    echo "ss does not show where it listens"
    return
  fi
  if [ "$1" = stop ]; then
    address=$(grep -vF 'pid=1,' <<<"$own" | addresses_in | sed -n 1p || true)
    if [ -n "$address" ]; then
      echo "it listens on $address and ssh.socket does not"
    fi
    return
  fi
  if ! named=$(addresses_in_the_files_of_sshd) || [ -z "$named" ]; then
    echo "its files name no address to listen on"
    return
  fi
  while read -r address; do
    if is_free_for_sshd "$address" "$others"; then
      opened+=$address$'\n'
    elif [ "$1" = restart ]; then
      echo "its files name $address, and that address is taken or is not of this server"
      return
    fi
  done <<<"$named"
  while read -r address; do
    case $address in
      *%*) any=$address ;;
      \[*) any="[::]:${address##*:}" ;;
      *) any="0.0.0.0:${address##*:}" ;;
    esac
    if ! grep -qxF -e "$address" -e "$any" <<<"$opened"; then
      echo "it listens on $address, which its files do not name or could not open again"
      return
    fi
  done <<<"$(addresses_in <<<"$own")"
}

addresses_of_sshd() {
  if [ "$1" = stop ]; then
    systemctl show --property=Listen --value ssh.socket
  else
    listeners_of_sshd | addresses_in
  fi | sed -nE 's/^\[?([^] ]+)\]?:([0-9]+)( .*)?$/\1 \2/p' | sed -e 's/^0\.0\.0\.0 /127.0.0.1 /' -e 's/^:: \(.*\)/::1 \1\n127.0.0.1 \1/' | sort -u
}

sshd_greets() {
  timeout 4 bash -c 'read -r line <"/dev/tcp/$1/$2" && [[ $line == SSH-* ]]' bash "$1" "$2" 2>/dev/null
}

those_that_greet() {
  local address port
  while read -r address port; do
    if sshd_greets "$address" "$port"; then
      echo "$address $port"
    fi
  done <<<"$1"
}

sshd_answers() {
  local deadline=$((SECONDS + 10))
  sleep 0.5
  until [ "$(those_that_greet "$1")" = "$1" ] && systemctl is-active --quiet ssh.service; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      return 1
    fi
    sleep 1
  done
}

start_sshd_again() {
  if [ "$1" = stop ]; then
    systemctl stop ssh.service || true
    systemctl reset-failed ssh.service ssh.socket || true
    systemctl restart ssh.socket
  elif ! systemctl is-active --quiet ssh.service && [ -z "$(those_that_greet "$2")" ]; then
    systemctl reset-failed ssh.service || true
    systemctl start ssh.service
  fi
}

login_of_this_session() {
  cat /proc/self/loginuid
}

all_of_root_in_the_files_of_sshd() {
  local from=192.0.2.1 there=192.0.2.2 port=22
  if [[ ${SSH_CONNECTION:-} =~ ^([0-9a-fA-F:.]+)\ [0-9]+\ ([0-9a-fA-F:.]+)\ ([0-9]+)$ ]]; then
    from=${BASH_REMATCH[1]} there=${BASH_REMATCH[2]} port=${BASH_REMATCH[3]}
  fi
  sshd -T -C "user=root,host=$from,addr=$from,laddr=$there,lport=$port"
}

root_in_the_files_of_sshd() {
  all_of_root_in_the_files_of_sshd | grep -E '^(permitrootlogin|passwordauthentication|(allow|deny)(users|groups)) '
}

said_of() {
  sed -n "s/^$2 //p" <<<"$1"
}

has_root_a_key() {
  local home file
  if said_of "$1" '\(authorizedkeyscommand\|trustedusercakeys\)' | grep -qvx none; then
    return 0
  fi
  home=$(getent passwd root | cut -d: -f6)
  for file in $(said_of "$1" authorizedkeysfile); do
    file=${file//%h/$home}
    file=${file//%u/root}
    file=${file//%U/0}
    [[ $file == /* ]] || file=$home/$file
    if [ -f "$file" ] && grep -qE '(^|[[:space:]])(ssh|ecdsa|sk)-' <<<"$(grep -viE '^[[:space:]]*#|command=' "$file")"; then
      return 0
    fi
  done
  return 1
}

has_root_a_password() {
  [[ $(getent shadow root | cut -d: -f2) == [!*\!]* ]]
}

lets_root_in() {
  local login list method ways=' ' missing
  login=$(said_of "$1" permitrootlogin)
  if [ "$login" = forced-commands-only ]; then
    return 1
  fi
  if [ "$(said_of "$1" pubkeyauthentication)" = yes ] && has_root_a_key "$1"; then
    ways+='publickey '
  fi
  if [ "$login" = yes ] && has_root_a_password; then
    [ "$(said_of "$1" passwordauthentication)" != yes ] || ways+='password '
    [ "$(said_of "$1" kbdinteractiveauthentication)" != yes ] || ways+='keyboard-interactive '
  fi
  [ "$(said_of "$1" gssapiauthentication)" != yes ] || ways+='gssapi-with-mic '
  [ "$(said_of "$1" hostbasedauthentication)" != yes ] || ways+='hostbased '
  for list in $(said_of "$1" authenticationmethods | grep . || echo any); do
    missing=
    for method in ${list//,/ }; do
      if [ "$method" = any ]; then
        [ "$ways" != ' ' ] || missing=1
      elif [[ $ways != *" ${method%%:*} "* ]]; then
        missing=1
      fi
    done
    if [ -z "$missing" ]; then
      return 0
    fi
  done
  return 1
}

in_one_line() {
  paste -sd, | sed 's/,/, /g'
}

what_may_shut_root_out() {
  local list names own
  if grep -x 'permitrootlogin no' <<<"$1"; then
    return
  fi
  for list in denyusers allowusers denygroups allowgroups; do
    names=$(said_of "$1" "$list")
    if [ -z "$names" ]; then
      continue
    fi
    case $list in
      *users) own=root ;;
      *) own=$(id -Gn root | tr ' ' '\n') || own= ;;
    esac
    case $list in
      deny*) if [ -n "$own" ] && ! grep -qxF -e "$own" <<<"$names" && ! grep -q '[^A-Za-z0-9_.-]' <<<"$names"; then continue; fi ;;
      *) if [ -n "$own" ] && grep -qxF -e "$own" <<<"$names"; then continue; fi ;;
    esac
    grep "^$list " <<<"$1" | in_one_line
    return
  done
}

is_root_in_over_ssh() {
  [ -n "${SSH_CONNECTION:-}" ] && [ "$(login_of_this_session)" = 0 ]
}

leave_sshd() {
  say "warning: sshd has not been made to read its files again: $1. The accounts of the sites log in the way the rest of sshd_config allows at once all the same, for the groups the rules of keel name go; sshd forgets the rules when it reads its files the next time. $2" >&2
}

reread_sshd() {
  local way lost root shut addresses
  if ! has_systemd; then
    return
  fi
  if ! systemctl is-active --quiet ssh.service; then
    say "warning: ssh.service does not run. An sshd that runs without it keeps the rules of keel until it ends, and they apply to nobody any more, for the groups they name go" >&2
    return
  fi
  if ! command -v ss >/dev/null; then
    leave_sshd "ss is not on this server, so nobody knows which of its addresses that would close" "Run apt-get install iproute2 and see that the files of sshd name every address ss -ltnp shows for it, for it reads them at the next start of the server at the latest"
    return
  fi
  if ! way=$(way_to_reread_sshd) || ! sshd -t || ! root=$(root_in_the_files_of_sshd); then
    leave_sshd "sshd -t or sshd -T does not end well" "Put its files right and run systemctl ${way:-reload} ssh.service with this session open"
    return
  fi
  if [ "$way" != reload ] && [ "$(systemctl show --property=KillMode --value ssh.service)" != process ]; then
    leave_sshd "ssh.socket has started it, and a stop of ssh.service would end the open sessions" "Run systemctl $way ssh.service when there are none"
    return
  fi
  if ! lost=$(what_sshd_would_lose "$way") || [ -n "$lost" ]; then
    leave_sshd "that could close SSH, for ${lost:-nobody knows where it listens}" "Name every address in use in /etc/ssh/sshd_config with Port or ListenAddress, or in ssh.socket when that one starts sshd, then run systemctl $way ssh.service with this session open and see that you can log in"
    return
  fi
  if is_root_in_over_ssh && { ! shut=$(what_may_shut_root_out "$root") || [ -n "$shut" ]; }; then
    leave_sshd "its files say ${shut:-what nobody could tell}, which keeps root out or may do so, and this is a session of root over SSH: sshd may not have read that, and then root could not log in any more" "If root needs to log in, put that right in /etc/ssh/sshd_config and the files it includes and run systemctl $way ssh.service with this session open. If root is to stay out, log in as a user of your own and run sudo systemctl $way ssh.service"
    return
  fi
  if ! addresses=$(addresses_of_sshd "$way") || ! addresses=$(those_that_greet "$addresses") || [ -z "$addresses" ]; then
    leave_sshd "it does not answer where it listens" "Run systemctl $way ssh.service with this session open and see that you can log in"
    return
  fi
  if is_root_in_over_ssh && { ! shut=$(all_of_root_in_the_files_of_sshd) || ! lets_root_in "$shut"; }; then
    leave_sshd "by its files root has no way in, no key they take and no password they take, and this is a session of root over SSH: sshd may not have read that, and then root could not log in any more" "Put a key of yours into /root/.ssh/authorized_keys, see that it lets you in, and run systemctl $way ssh.service with this session open"
    return
  fi
  say "note: sshd reads all of its files again, so what somebody has changed there since it read them last takes effect too; for root they say $(in_one_line <<<"$root")"
  if systemctl "$way" ssh.service && sshd_answers "$addresses"; then
    return
  fi
  say "warning: sshd does not answer after systemctl $way ssh.service at every address where it did, or ssh.service has ended" >&2
  if ! start_sshd_again "$way" "$addresses" || ! sshd_answers "$addresses"; then
    say "warning: ssh.service does not run sshd the way it should. Keep this session open, do not start ssh.service while ss -ltnp shows an sshd, and see journalctl -u ssh.service" >&2
  fi
}

are_rules_of_keel() {
  local sum
  sum=$(sha256sum <"$ACCESS_RULES") && [[ " ${ACCESS_RULES_SUMS[*]} " == *" ${sum%% *} "* ]]
}

set_rules_aside() {
  local kept=${ACCESS_RULES%.conf}.changed number=1 way turn="make sshd read its files again"
  while [ -e "$kept" ] || [ -L "$kept" ]; do
    number=$((number + 1))
    kept=${ACCESS_RULES%.conf}.changed.$number
  done
  mv -nT "$ACCESS_RULES" "$kept"
  if has_systemd && command -v ss >/dev/null && way=$(way_to_reread_sshd); then
    turn="run systemctl $way ssh.service"
  fi
  say "moved $ACCESS_RULES to $kept"
  say "warning: somebody has changed the rules of keel for SSH, so they are kept as $kept, which sshd does not read, and sshd has not been made to read its files again. What sshd has read of the lines of somebody else holds until it reads its files the next time, at the next start of the server at the latest, and not after that. If somebody needs them to log in, root among them, put them into another file of ${ACCESS_RULES%/*} whose name ends in .conf, see that sshd -t ends well and that the files of sshd name every address ss -ltnp shows for it, and $turn with this session open" >&2
}

mounted_in() {
  local place
  while read -r _ _ _ _ place _; do
    printf -v place '%b' "${place//\\/\\0}"
    if [[ $place == "$1"/* ]]; then
      printf '%s\n' "$place"
    fi
  done <"$MOUNTS"
}

take_away_the_keys() {
  local file name uid
  for file in "$ACCESS_KEYS"/*; do
    if [ ! -f "$file" ]; then
      continue
    fi
    name=${file##*/}
    uid=$(sed -n '1s/^# keel access 1 uid=\([1-9][0-9]*\) .*/\1/p' "$file")
    rm -f "$file"
    if [ -z "$uid" ] || [ "$uid" != "$(id -u -- "$name" 2>/dev/null)" ]; then
      continue
    fi
    rm -f "${LINGER:?}/$name"
    if has_systemd && command -v loginctl >/dev/null; then
      loginctl terminate-user "$uid" 2>/dev/null || true
    fi
    pkill -KILL -x -u "$uid" 'sshd|sshd-session' || [ "$?" -eq 1 ] \
      || say "warning: the sessions of $name over SSH are not ended; end the processes sshd and sshd-session of $name" >&2
  done
  rm -rf --one-file-system "$ACCESS_KEYS"
  say "removed $ACCESS_KEYS"
}

take_away_the_roots() {
  local root place
  for root in "$ACCESS_ROOTS"/*; do
    if [ -L "$root" ] || [ ! -d "$root" ]; then
      continue
    fi
    while read -r place; do
      [ -z "$place" ] || umount --lazy -- "$place" || true
    done <<<"$(mounted_in "$root" | tac)"
    if [ -n "$(mounted_in "$root")" ]; then
      say "warning: $root stays: the files of a site are mounted in it" >&2
    elif ! find "$root" -xdev -depth -type d -exec rmdir -- {} +; then
      say "warning: $root is not empty and stays" >&2
    fi
  done
}

take_away_the_limits() {
  local file gone=
  for file in "$UNIT_DIR"/user-*.slice.d/"$ACCESS_LIMITS"; do
    if [ -f "$file" ]; then
      rm -f "$file"
      rmdir "${file%/*}" 2>/dev/null || true
      gone=1
    fi
  done
  if [ -n "$gone" ] && has_systemd; then
    systemctl daemon-reload || true
  fi
}

remove_access() {
  local group entry
  if [ -e "$ACCESS_KEYS" ]; then
    begin "removing the keys that let the accounts of the sites in over SSH"
    take_away_the_keys
  fi
  take_away_the_roots
  take_away_the_limits
  if [ -e "$ACCESS_RULES" ]; then
    begin "removing the rules of SSH for the accounts of the sites"
    if are_rules_of_keel; then
      rm "$ACCESS_RULES"
      say "removed $ACCESS_RULES"
      reread_sshd
    else
      set_rules_aside
    fi
    say "warning: the accounts of the sites log in over SSH the way the rest of sshd_config allows again, by the keys in their own directories too" >&2
  fi
  for group in "${ACCESS_GROUPS[@]}"; do
    if getent group "$group" >/dev/null; then
      groupdel "$group"
      say "removed the group $group"
    fi
  done
  for entry in "$ACCESS_ROOTS" "$ACCESS_LIB"; do
    if [ -e "$entry" ] && ! rmdir "$entry"; then
      say "warning: $entry is not empty and stays" >&2
    fi
  done
}

report_containers() {
  say ""
  say "The containers of keel, their images and volumes are kept, and so are"
  say "$CONTAINER_LIB, which holds their settings and secrets, and the directories of the"
  say "stacks, /srv/containers unless agent.yaml names another place."
  if [ -f "$CONTAINER_NAMES" ]; then
    say "$CONTAINER_NAMES is kept as well: Podman takes the port of its"
    say "name server from it, and without it the containers left do not find each other by name."
  fi
  say "A container whose engine did not answer is not listed. What removes them:"
  local line
  for line in "${container_leftovers[@]}"; do
    say "  $line"
  done
  say "  rm -rf $CONTAINER_LIB"
}

remove_guard_setup() {
  local unit link table had_guard=0
  step="turning the firewall of keel off"
  if has_guard; then
    had_guard=1
    begin "$step"
  fi
  for unit in "${GUARD_UNITS[@]}"; do
    stop_unit "$unit"
    if [ -f "$UNIT_DIR/$unit" ]; then
      rm -f "$UNIT_DIR/$unit"
      say "removed $UNIT_DIR/$unit"
    fi
  done
  if has_systemd; then
    systemctl daemon-reload || true
    if [ "$had_guard" -eq 1 ] && systemctl is-active --quiet keel-privileged.service; then
      guard_leftovers+=("keel-privileged.service still runs and may load rules again")
    fi
  fi
  for link in "${GUARD_LINKS[@]}"; do
    if ! rm -f "${GUARD_LIB:?}/$link"; then
      guard_leftovers+=("$GUARD_LIB/$link is not removed, and keel installed again may load its rules")
    fi
  done
  table=$(guard_table)
  case $table in
    loaded)
      if nft delete table inet "$GUARD_TABLE"; then
        say "removed the nftables table $GUARD_TABLE"
      else
        guard_leftovers+=("nft did not remove the table $GUARD_TABLE")
      fi
      ;;
    unknown) guard_leftovers+=("nft does not say whether the table $GUARD_TABLE is in the kernel") ;;
    missing)
      if [ "$had_guard" -eq 1 ]; then
        guard_leftovers+=("there is no nft on this server to take the table $GUARD_TABLE out of the kernel")
      fi
      ;;
  esac
}

report_guard() {
  local line
  if [ ${#guard_leftovers[@]} -gt 0 ]; then
    say ""
    say "warning: the firewall of keel may still close ports of this server:" >&2
    for line in "${guard_leftovers[@]}"; do
      say "  $line" >&2
    done
    say "What turns it off:" >&2
    say "  systemctl stop keel-privileged.service; rm $GUARD_LIB/current; nft delete table inet $GUARD_TABLE" >&2
  fi
  if [ "$purge" -eq 0 ] && [ -e "$GUARD_LIB/versions" ]; then
    say "The versions of the rules of the firewall are kept in $GUARD_LIB."
    if [ ${#guard_leftovers[@]} -eq 0 ]; then
      say "None of them is in force: keel installed again starts with the firewall off."
    fi
  fi
}

remove_binary() {
  begin "removing $LINK and $OPT"
  if [ -L "$LINK" ]; then
    rm -f "$LINK"
    say "removed $LINK"
  fi
  if [ -e "$OPT" ]; then
    rm -rf "$OPT"
    say "removed $OPT"
  fi
}

pg_socket_port() {
  local socket
  for socket in "$PG_SOCKET_DIR"/.s.PGSQL.*; do
    if [ -S "$socket" ]; then
      printf '%s\n' "${socket##*.}"
      return 0
    fi
  done
  return 1
}

pg_sql() {
  (cd / && runuser -u postgres -- env -i PATH=/usr/bin:/bin HOME=/var/lib/postgresql psql -X -U postgres -h "$PG_SOCKET_DIR" -p "$pg_port" -d postgres -qAt -v ON_ERROR_STOP=1 -c "$1")
}

drop_database() {
  begin "dropping the database keel and the role keel"
  if ! pg_port=$(pg_socket_port); then
    say "no Postgres server answers on $PG_SOCKET_DIR; the database keel and the role keel are not dropped"
    return
  fi
  if ! getent passwd postgres >/dev/null || ! command -v psql >/dev/null 2>&1; then
    say "no postgres user or psql on this host; the database keel and the role keel are not dropped"
    return
  fi
  if [ "$(pg_sql "SELECT 1 FROM pg_database WHERE datname = 'keel'")" = "1" ]; then
    pg_sql "DROP DATABASE keel WITH (FORCE)" >/dev/null
    say "dropped the database keel"
  else
    say "the database keel does not exist"
  fi
  if [ "$(pg_sql "SELECT 1 FROM pg_roles WHERE rolname = 'keel'")" = "1" ]; then
    pg_sql "DROP ROLE keel" >/dev/null
    say "dropped the role keel"
  else
    say "the role keel does not exist"
  fi
}

remove_data() {
  begin "removing $ETC, $LIB, $SOFTWARE, $SCHEDULE, $GUARD_LIB, $AGENT, $RUN and $AGENT_RUN"
  local path entry
  for path in "$ETC" "$RUN" "$SOFTWARE" "$SCHEDULE" "$AGENT" "$AGENT_RUN" "$GUARD_LIB" "${TASK_LOGS[@]}"; do
    if [ -e "$path" ]; then
      rm -rf "$path"
      say "removed $path"
    fi
  done
  if [ -e "$NODE_STATE" ]; then
    rm -rf "$NODE_STATE"
    say "removed $NODE_STATE"
  fi
  if [ ! -e "$LIB" ]; then
    return
  fi
  if [ "$keep_backups" -eq 1 ] && [ -d "$LIB/backups" ]; then
    for entry in "$LIB"/* "$LIB"/.[!.]*; do
      if [ -e "$entry" ] && [ "$entry" != "$LIB/backups" ]; then
        rm -rf "$entry"
      fi
    done
    say "removed $LIB except $LIB/backups"
  else
    rm -rf "$LIB"
    say "removed $LIB"
  fi
}

remove_user() {
  begin "removing the unix user and group keel"
  if getent passwd keel >/dev/null; then
    userdel keel
    say "removed the user keel"
  else
    say "the user keel does not exist"
  fi
  if getent group keel >/dev/null; then
    groupdel keel
    say "removed the group keel"
  fi
}

report() {
  say ""
  if [ "$purge" -eq 1 ] && [ "$keep_backups" -eq 1 ]; then
    say "keel is removed from $(hostname) together with its data; the backup archives stay under $LIB/backups. The Postgres server stays installed."
  elif [ "$purge" -eq 1 ]; then
    say "keel is removed from $(hostname) together with its data. The Postgres server stays installed."
  else
    say "keel is removed from $(hostname). Kept: $ETC, $LIB, $SOFTWARE, $SCHEDULE, $AGENT, the unix user keel and the database keel."
    if [ -e "$ACCESS_RULES" ]; then
      say "Kept as well: $ACCESS_RULES and the groups ${ACCESS_GROUPS[*]}, so that the accounts of the sites do not get back the entry over SSH they had before keel. The keys in $ACCESS_KEYS still let them in, and nobody watches over them any more; rm -rf $ACCESS_KEYS ends that for new sessions."
    fi
    say "Run uninstall.sh --purge to remove them as well."
  fi
  if [ "$is_node" -eq 1 ]; then
    say "The panel still lists this node: remove it there as well."
  fi
}

main() {
  parse_args "$@"
  trap on_error ERR
  if [ "$keep_backups" -eq 1 ] && [ "$purge" -eq 0 ]; then
    fail "--keep-backups goes with --purge; without --purge the data stays in place anyway"
  fi
  if [ "$(id -u)" -ne 0 ]; then
    fail "run as root"
  fi
  find_node
  check_node_empty
  confirm
  local had_containers=0
  if has_containers_setup; then
    had_containers=1
  fi
  remove_service
  remove_guard_setup
  if [ "$had_containers" -eq 1 ]; then
    remove_containers_setup
  else
    remove_container_units
  fi
  remove_mail_filter
  remove_webmail
  remove_binary
  if [ "$purge" -eq 1 ]; then
    if [ "$is_node" -eq 0 ]; then
      drop_database
    fi
    remove_data
    remove_webmail_data
    remove_mail_keys
    remove_access
    remove_user
  fi
  report
  report_guard
  if [ "$had_containers" -eq 1 ]; then
    report_containers
  fi
}

pg_port=5432
main "$@"
