#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

BEFORE=${STAND_BEFORE:-}

usage() {
  cat <<EOF
usage: update.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, mail.sh,
channel/, a release channel with the keel of this tree, release.pub, the key it is signed with,
install-before.sh, the installer of the release \$STAND_BEFORE, and before/, the files of that release
as the public channel has them.

That release, one without the signer, is installed with the products dns and panel by its own installer.
It takes the files from a web server on the loopback address and verifies them with the key it carries.
That server and the channel it left in config.yaml are gone before anything else is looked at.
Then the panel makes two accounts: site-a owns alpha.test and site-b owns beta.test, each with a zone,
a mail domain and a mailbox. The path unit of that release then updates it to the keel of this
tree, and the row Mail of the components is turned on, first beside a filter of root and then without
it, which finishes the setup.

It says that the letters of the programs arrive before the update, after it, while Mail is being
finished and after that, that beside a filter of root Mail is finished without anything of the
signer and the agent says why nobody signs, that the signer comes once that filter is gone, that
agent.yaml gets the class of the signer and nothing else, and that the mail domains made before the
update get their keys, their records and their signatures with nobody asking for them.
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
# shellcheck source=hack/mail-stand/before.sh
. ./before.sh

OWN_CLEANUP='own-cleanup unix n - y - 0 cleanup'

has_no_signer() {
  ! dpkg-query -W -f '${db:Status-Status}' rspamd 2>/dev/null | grep -qx installed \
    && ! grep -F mail_signing "$POLICY" && ! grep -F keel-cleanup "$MASTER_CF" \
    && [ ! -e "/etc/$FILTER" ] && [ ! -e "$SEAL" ]
}
window_offers() {
  local answer
  answer=$(ctl keel.component.on_preview 'ids=["hosting.mail"]') || true
  log "keel.component.on_preview: $answer"
  jq -e '(.data | type) == "object" and .data.refused != true' <<<"$answer"
}
has_only_the_mark() {
  [ "$(ls -A "/etc/$FILTER")" = own-filter ] && rights "$OWN_MARK" 'root:root 644' \
    && ! systemctl is-active "$UNIT" && ! systemctl is-enabled "$UNIT" \
    && [ ! -e "$SEAL" ] && [ ! -e "$KEYS" ] && ! getent passwd "$FILTER" \
    && cmp work/agent.yaml "$POLICY" && cmp work/master.cf "$MASTER_CF" \
    && [ -e /etc/postfix/keel/own-submission ] && ! ss -Hlnt | grep -E ':(465|587) '
}
checks_as_filtered() {
  local id row
  id=$(ctl hosting.mail.domain.list | jq -er '.data.data[0].id') || return 1
  row=$(ctl hosting.mail.domain.check "id=$id" \
    | jq -c '.data.rows[] | select(.record == "dkim")') || return 1
  log "the DKIM row of hosting.mail.domain.check: $row"
  jq -e '.key == "hosting.mail.check.dkim.own_filter"' <<<"$row"
}
is_refused_without_the_class() {
  ask hosting.mail.sign.state '{}' && refused_as host.error.policy \
    && ask hosting.mail.sign.set '{"signers": [], "hourlyLimit": 200}' && refused_as host.error.policy
}
tells_the_agent() {
  "$@" >"$POLICY.new" && chown --reference="$POLICY" "$POLICY.new" \
    && chmod --reference="$POLICY" "$POLICY.new" && mv "$POLICY.new" "$POLICY" \
    && systemctl restart keel-privileged.service && eventually 30 ask hosting.mail.sign.state '{}'
}
says_nobody_signs() {
  local rows='{"signers": [{"domain": "alpha.test", "selector": "one", "uids": [0]}], "hourlyLimit": 200}'
  state_is '.doubt.reason == "own_filter" and .keys == []' \
    && ask hosting.mail.sign.set "$rows" \
    && jq -e '.ok and .data.doubt.reason == "own_filter" and (.data.skipped | length) == 1' <<<"$ANSWER" \
    && [ ! -e "$KEYS" ] && [ ! -e "$SEAL" ]
}
asks_the_agent_there() {
  local status=0
  tells_the_agent sed 's/ classes: { backup:/ classes: { mail_signing: {}, backup:/' "$POLICY" \
    && says_nobody_signs || status=1
  tells_the_agent cat work/agent.yaml && cmp work/agent.yaml "$POLICY" && return "$status"
}
takes_the_mark_and_refuses() {
  ! set_up && grep -qF "$SKIPS_RULES" work/setup.log && [ -z "$(ls -A "/etc/$FILTER")" ] \
    && refuses_over "$SKIPS_RULES"
}
filters_of_others() {
  postconf -e "non_smtpd_milters = $FOREIGN_MILTER"
  run_fact systemctl reload postfix.service
  cp "$MASTER_CF" work/master.cf
  verdict R1 "the dialog of Turn on beside a filter in main.cf" "it offers to finish Mail" \
    "it does not" window_offers
  finished R1 " beside a filter in main.cf" || return 1
  verdict R1 "the server after that" "the mark of that filter and nothing of the signer" \
    "it is not" has_only_the_mark
  verdict R1 "the row Mail" "on, nothing to install, it tells of the filter" "it is not" \
    eventually 90 shows_own_filter
  verdict R1 "the DKIM row of the check of a mail domain" "it tells of the filter" "it does not" \
    eventually 150 checks_as_filtered
  verdict R1 "the problems of the mail" "none" "there is one" no_problem_is_left
  verdict R1 "a second Turn on" "no task, and nothing changes" "it changes something" repeats_quietly
  verdict R1 "the operations of the signer without their class in agent.yaml" "refused" "let in" \
    is_refused_without_the_class
  verdict R1 "the same with the class" "nobody signs because of that filter, and nothing is made" \
    "it does not say so" asks_the_agent_there
  mail_of_a
  expect_unsigned R1 "a letter after that"
  postconf -X non_smtpd_milters

  postconf -M "own-cleanup/unix=$OWN_CLEANUP"
  postconf -P -e pickup/unix/cleanup_service_name=own-cleanup
  run_fact systemctl reload postfix.service
  verdict R2 "the setup beside a cleanup service of somebody else" "nothing changes" \
    "something changes" changes_nothing_beside
  mail_of_a
  expect_unsigned R2 "a letter after that"
  postconf -P -X pickup/unix/cleanup_service_name
  postconf -M -X own-cleanup/unix
  run_fact systemctl reload postfix.service

  postconf -e "header_checks = regexp:/etc/postfix/own_checks"
  verdict R3 "the setup beside header_checks of root" "nothing changes" "something changes" \
    changes_nothing_beside
  postconf -X header_checks
  postconf -e "receive_override_options = no_header_body_checks"
  verdict R4 "the setup beside no_header_body_checks alone" "refused, only the mark goes" \
    "it is not, or something else changes" takes_the_mark_and_refuses
  verdict R4 "the row Mail" "unfinished" "it is not" eventually 90 is_unfinished
  postconf -X receive_override_options
  run_fact systemctl reload postfix.service
  return 0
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
are_both_out() {
  record_is_out alpha.test "$(selector_of alpha.test)" \
    && record_is_out beta.test "$(selector_of beta.test)"
}

scenario() {
  AFTER=$(cat channel/version)
  PRODUCTS=dns,panel
  must P1 "keel $BEFORE with the products dns and panel" "installed" "it is not" installs_the_release_before \
    || { shows_the_end_of_the_installer >&2; return 0; }
  must P2 "the BIND of the panel" "it is the resolver of the server" "it is not" asks_bind || return 0
  must P2 "two accounts, each with a zone, a user, a mail domain and a mailbox" "made by the panel" \
    "they are not" owners || return 0
  verdict P3 "the server of that release" "it has no signer" "it has one" has_no_signer
  mail_of_a
  expect_unsigned M1 "a letter before the update"

  must P4 "the update to keel $AFTER" "it runs" "it does not" updates || return 0
  mail_of_a
  expect_unsigned M2 "a letter after the update"
  verdict P5 "the row Mail after the update" "unfinished, with a button that finishes it" \
    "it is not" eventually 90 is_unfinished
  filters_of_others || return 0

  finished F1 " without a filter of root" || return 0
  verdict F3 "the row Mail" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict F3 "the signer" "enabled and running" "it is not" is_running "$UNIT"
  verdict F3 "the rspamd.service of the package" "masked, and it never ran" "it is not" stock_is_off
  verdict F4 "agent.yaml" "the class of the signer is added and nothing else, the old file is kept" \
    "other changes" adds_the_class_alone
  verdict F4 "the host agent" "it has read the new policy" "it has not" agent_is_new
  verdict F4 "hosting.mail.sign.state as the panel user" "the signer listens, the wiring is safe" \
    "it does not say so" state_is '.running and .listening and .doubt == null'
  verdict F5 "a second Turn on" "no task, and nothing changes" "it changes something" repeats_quietly
  verdict F5 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing

  must M3 "the domains made before the update" "in the signing table, with nobody asking for it" \
    "they are not after 7 minutes" eventually 420 are_both_in_the_table || return 0
  verdict M3 "their DKIM records in BIND" "the keys of the server" "others" are_both_out
  takes_effect M4 "alpha.test by its owner" becomes_signed_by "$(selector_of alpha.test)"
  mail_from site-b box@alpha.test <<<'From: web@beta.test' || true
  expect_signed M5 "beta.test by its owner" beta.test "$(selector_of beta.test)"
}

host_name
scenario | tee -a out/results.txt
