#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

BEFORE=${STAND_BEFORE:-}

usage() {
  cat <<EOF
usage: update.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, mail.sh,
channel/, a release channel with the keel of this tree, release.pub, the key it is signed with, and
install-before.sh, the installer of the release \$STAND_BEFORE.

That release, one without the signer, is installed from the public channel with the product panel,
and the panel makes alpha.test and beta.test with a mailbox each. The path unit of that release then
updates it to the keel of this tree, and the row Mail of the components is turned on, which finishes
the setup.

It says that the letters of the programs arrive before the update, after it, while Mail is being
finished and after that, that a filter of somebody else is refused and nothing changes then, and
that agent.yaml gets the class of the signer and nothing else.
EOF
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

if [ -z "$BEFORE" ]; then
  echo "STAND_BEFORE names no release" >&2
  exit 2
fi
# shellcheck source=hack/mail-stand/mail.sh
. ./mail.sh

OFFER=/srv/mail-stand
REQUEST=/var/lib/keel/update.request
DROP_IN_DIR=/etc/systemd/system/keel-update.service.d
OWN_CLEANUP='own-cleanup unix n - y - 0 cleanup'
AFTER=
TASK=
ANSWER=

runs() { [ "$("$KEEL" --version)" = "keel $1" ]; }
has_no_signer() {
  ! dpkg-query -W -f '${db:Status-Status}' rspamd 2>/dev/null | grep -qx installed \
    && ! grep -F mail_signing "$POLICY" && ! grep -F keel-cleanup "$MASTER_CF" \
    && [ ! -e "/etc/$FILTER" ] && [ ! -e "$SEAL" ]
}
installs_the_release_before() {
  install_keel install-before.sh --channel beta --version "$BEFORE" && runs "$BEFORE"
}

is_updated() {
  local pid
  pid=$(systemctl show --value --property MainPID keel.service)
  runs "$AFTER" && [ "$(readlink "/proc/$pid/exe")" = "/opt/keel/versions/$AFTER/keel" ] \
    && [ "$(systemctl is-active keel-update.service)" = inactive ] \
    && ctl keel.component.list | jq -e 'has("data")'
}
updates() {
  mkdir -p "$DROP_IN_DIR" "$OFFER"
  mv channel release.pub "$OFFER/"
  cat >"$DROP_IN_DIR/stand.conf" <<EOF
[Service]
ExecStart=
ExecStart=$KEEL privileged update --from-request --channel-url file://$OFFER/channel --release-key $OFFER/release.pub
EOF
  systemctl daemon-reload
  jq -cn --arg version "$AFTER" '{version: $version, channel: "beta", requested_by: "mail-stand"}' \
    | runuser -u keel -- tee "$REQUEST.tmp" || return 1
  runuser -u keel -- mv "$REQUEST.tmp" "$REQUEST" || return 1
  eventually 300 is_updated
}

turn_on() {
  ANSWER=$(ctl keel.component.on 'ids=["hosting.mail"]') || true
  log "keel.component.on: $ANSWER"
  TASK=$(jq -r '.data.task.id // empty' <<<"$ANSWER")
  [ -n "$TASK" ]
}
task_is_over() {
  case $(ctl task.get "id=$TASK" | jq -r '.data.state') in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
task_said() {
  local told
  told=$(ctl task.get "id=$TASK") || true
  log "task.get: $told"
  jq -e "$1" <<<"$told"
}
window_refuses() {
  local answer
  answer=$(ctl keel.component.on_preview 'ids=["hosting.mail"]') || true
  log "keel.component.on_preview: $answer"
  jq -e --arg words "$OWN_FILTER" '.data.refused == true and (.data.banner | test($words))' \
    <<<"$answer"
}
turn_on_is_refused() {
  if turn_on; then
    eventually 300 task_is_over && task_said '.data.state == "failed"' \
      && task_said ".data.error | tostring | test(\"$OWN_FILTER\")"
  else
    jq -e --arg words "$OWN_FILTER" '.ok == false and (.error | tostring | test($words))' \
      <<<"$ANSWER"
  fi
}
panel_refuses() {
  snapshot >out/before
  window_refuses && turn_on_is_refused && is_as_it_was
}
filters_of_others() {
  postconf -e "non_smtpd_milters = $FOREIGN_MILTER"
  run_fact systemctl reload postfix.service
  verdict R1 "Turn on of Mail beside a filter in main.cf" "refused, nothing changes" \
    "it is not, or something changes" panel_refuses
  mail_of_a
  expect_unsigned R1 "a letter after that refusal"
  postconf -X non_smtpd_milters

  postconf -M "own-cleanup/unix=$OWN_CLEANUP"
  postconf -P -e pickup/unix/cleanup_service_name=own-cleanup
  run_fact systemctl reload postfix.service
  verdict R2 "the setup beside a cleanup service of somebody else" "refused, nothing changes" \
    "it is not, or something changes" refuses_over
  mail_of_a
  expect_unsigned R2 "a letter after that refusal"
  postconf -P -X pickup/unix/cleanup_service_name
  postconf -M -X own-cleanup/unix
  run_fact systemctl reload postfix.service

  postconf -e "header_checks = regexp:/etc/postfix/own_checks"
  verdict R3 "the setup beside header_checks of root" "refused, nothing changes" \
    "it is not, or something changes" refuses_over
  postconf -X header_checks
  postconf -e "receive_override_options = no_header_body_checks"
  verdict R4 "the setup beside no_header_body_checks" "refused, nothing changes" \
    "it is not, or something changes" refuses_over "$SKIPS_RULES"
  postconf -X receive_override_options
  run_fact systemctl reload postfix.service
}

have_arrived() {
  local number=$1
  while [ "$number" -le "$NUMBER" ]; do
    grep -rqlxF "Subject: stand letter $number" "$MAIL"/*/Maildir/new || return 1
    number=$((number + 1))
  done
}
finished() {
  local first=$((NUMBER + 1)) deadline=$((SECONDS + 900))
  cp -p "$POLICY" work/agent.yaml
  must F1 "Turn on of the unfinished Mail" "it starts a task" "there is no task" turn_on || return 1
  until task_is_over || [ "$SECONDS" -ge "$deadline" ]; do
    mail_of_a
    sleep 2
  done
  must F1 "the task that finishes Mail" "it ends well" "it does not" \
    task_said '.data.state == "done"' || return 1
  if eventually "$BOUND" have_arrived "$first"; then
    ok F2 "the letters sent while Mail was being finished" "all $((NUMBER - first + 1)) arrive"
  else
    fail F2 "the letters sent while Mail was being finished" "some of $((NUMBER - first + 1)) do not"
  fi
}

adds_the_class_alone() {
  cmp work/agent.yaml "$POLICY.before-mail" \
    && cmp work/agent.yaml <(sed 's/ mail_signing: {},//' "$POLICY") \
    && [ "$(grep -oF 'mail_signing: {}' "$POLICY" | wc -l)" -eq 1 ]
}
agent_is_new() {
  local started changed
  started=$(date -d "$(systemctl show --value --property ExecMainStartTimestamp keel-privileged.service)" +%s)
  changed=$(stat -c %Z "$POLICY")
  log "agent.yaml changed at $changed, the agent started at $started"
  systemctl is-active --quiet keel-privileged.service && [ "$started" -ge "$changed" ]
}
repeats_quietly() {
  snapshot >out/before
  ANSWER=$(ctl keel.component.on 'ids=["hosting.mail"]') || return 1
  log "keel.component.on again: $ANSWER"
  jq -e '.data.changed == false and (.data | has("task") | not)' <<<"$ANSWER" && is_as_it_was
}

scenario() {
  AFTER=$(cat channel/version)
  must P1 "keel $BEFORE with the product panel" "installed" "it is not" installs_the_release_before \
    || return 0
  must P2 "two mail domains with a mailbox each" "made by the panel" "they are not" mailboxes \
    || return 0
  people
  verdict P3 "the server of that release" "it has no signer" "it has one" has_no_signer
  mail_of_a
  expect_unsigned M1 "a letter before the update"

  must P4 "the update to keel $AFTER" "it runs" "it does not" updates || return 0
  mail_of_a
  expect_unsigned M2 "a letter after the update"
  verdict P5 "the row Mail after the update" "unfinished, with a button that finishes it" \
    "it is not" eventually 90 is_unfinished
  filters_of_others
  verdict P6 "the server after the refusals" "it has no signer" "it has one" has_no_signer

  finished || return 0
  verdict F3 "the row Mail" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict F3 "the signer" "enabled and running" "it is not" is_running "$UNIT"
  verdict F3 "the rspamd.service of the package" "masked, and it never ran" "it is not" stock_is_off
  verdict F4 "agent.yaml" "the class of the signer is added and nothing else, the old file is kept" \
    "other changes" adds_the_class_alone
  verdict F4 "the host agent" "it has read the new policy" "it has not" agent_is_new
  verdict F4 "hosting.mail.sign.state as the panel user" "the signer listens, there are no keys" \
    "it does not say so" state_is '.running and .listening and .doubt == null and .keys == []'
  verdict F5 "a second Turn on" "no task, and nothing changes" "it changes something" repeats_quietly
  verdict F5 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing

  mail_of_a
  expect_unsigned M3 "a letter after that, while there is no table"
  names
  table "$(id -u site-a):alpha.test one" "$(id -u site-b):beta.test one"
  takes_effect M4 "the first table" becomes_signed_by one
  mail_from site-b box@alpha.test <<<'From: web@beta.test' || true
  expect_signed M5 "beta.test by its owner" beta.test one
}

host_name
scenario | tee -a out/results.txt
