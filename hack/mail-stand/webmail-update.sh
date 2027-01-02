#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

BEFORE=${STAND_BEFORE:-}

usage() {
  cat <<EOT
usage: webmail-update.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it what it puts beside
sending-update.sh.

The release \$STAND_BEFORE, which has all of the mail but the client of the browser, is installed with the
product panel. Two accounts get two mailboxes each. Then it is updated to the keel of this tree and the
unfinished row Mail of the components is turned on.

It says that the update alone changes nothing of the mail: /webmail answers 503, the configuration, the
process and the penalty of dovecot are the ones of before, nothing of the client is there but its unit file,
and letters arrive, are read and are sent. Once Mail is finished a mailbox is read and
writes in the browser. A client
that finds itself under that release again ends and is not started over and over, and the agent of that
release has no doubt about the signer, for which it would empty the table of who signs.
EOT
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
# shellcheck source=hack/mail-stand/sending-lib.sh
. ./sending-lib.sh
# shellcheck source=hack/mail-stand/webmail-lib.sh
. ./webmail-lib.sh

mail_as_it_is() {
  doveconf -n || return 1
  find /etc/dovecot /etc/postfix -type f -not -name '*.db' -not -path '/etc/postfix/keel/*' \
    -printf '%p %u:%g %m ' -exec sha256sum {} \; | sort
  systemctl show --property Id,MainPID,ExecMainStartTimestampMonotonic dovecot.service
}
is_kept() { mail_as_it_is >work/mail-before; }
is_the_same() { diff work/mail-before <(mail_as_it_is); }
has_nothing_of_the_client() {
  local path
  for path in "$CLIENT_DROP_IN" /etc/keel-webmail /etc/tmpfiles.d/keel-webmail.conf \
    /run/keel-webmail /run/keel-mail /var/lib/keel-webmail; do
    [ ! -e "$path" ] || { echo "$path is there"; return 1; }
  done
  ! getent passwd keel-webmail && ! systemctl is-active "$CLIENT" && ! systemctl is-enabled "$CLIENT"
}
works_as_before() {
  local number=$1
  expect_delivered "$number" "a letter of a program"
  verdict "$number" "the mailbox over IMAP" "it is read" "it is not" reads_mail box@beta.test
  works_from_mail_programs "$number"
}
gives_up_on_the_release_before() {
  local link=/opt/keel/bin/current now
  now=$(readlink "$link") || return 1
  ln -sfn "/opt/keel/versions/$BEFORE/keel" "$link"
  systemctl restart "$CLIENT"
  sleep 8
  systemctl show --property ActiveState,NRestarts,ExecMainStatus "$CLIENT" | tee work/given-up
  ln -sfn "$now" "$link"
  grep -qx ActiveState=failed work/given-up && grep -qx NRestarts=0 work/given-up \
    && grep -qx ExecMainStatus=2 work/given-up
}
leaves_no_doubt_to_the_release_before() {
  local link=/opt/keel/bin/current now is_fine=0
  now=$(readlink "$link") || return 1
  ln -sfn "/opt/keel/versions/$BEFORE/keel" "$link"
  systemctl restart keel-privileged.service && eventually 30 state_is '.running and .doubt == null' \
    && [ "$(readlink "/proc/$(systemctl show --value --property MainPID keel-privileged.service)/exe")" \
      = "/opt/keel/versions/$BEFORE/keel" ] || is_fine=1
  ln -sfn "$now" "$link"
  systemctl restart keel-privileged.service && eventually 30 state_is '.doubt == null' \
    && return "$is_fine"
}
is_back() { systemctl start "$CLIENT" && eventually 15 is_signed_in; }

scenario() {
  AFTER=$(cat channel/version)
  must P1 "keel $BEFORE with the product panel" "installed" "it is not" installs_the_release_before \
    || { shows_the_end_of_the_installer >&2; return 0; }
  people
  must P2 "two accounts with two mailboxes each" "made by the panel" "they are not" \
    boxes_with_aliases || return 0
  must P3 "the certificate of the mail" "one file with its key" "it is not" knows_the_certificate \
    || return 0
  verdict P3 "the row Mail of that release" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict P3 "the penalty of its dovecot" "there" "it is not" has_the_penalty
  works_as_before M1
  must P3 "the configuration and the process of its dovecot" "known" "they are not" is_kept || return 0

  must P4 "the update to keel $AFTER" "it runs" "it does not" updates || return 0
  verdict S1 "the row Mail after the update" "unfinished, with a button that finishes it" \
    "it is not" eventually 90 is_unfinished
  verdict S1 "/webmail" "503, to be asked again in 5 s" "it is not" is_away
  verdict S1 "the configuration of dovecot and postfix, and the process of dovecot" \
    "the ones of before the update" "they are not" is_the_same
  verdict S1 "the penalty of dovecot" "there" "it is not" has_the_penalty
  verdict S1 "the client" "nothing of it but its unit, which is off" "there is more" \
    has_nothing_of_the_client
  works_as_before M2

  watches_imap
  finished F1 "" || { rm -f work/watching; return 0; }
  verdict F1 "IMAP during that task" "silent for $((SILENCE / 1000)) s at most beside the stop of dovecot" \
    "silent for longer" was_silent_for_a_restart
  verdict F2 "the row Mail" "on, nothing to install" "it is not" eventually 90 shows_on
  must W1 "a mailbox made before the update, at the page of the panel" "signed in" "it is not" \
    signs_in_the_browser box@beta.test || return 0
  verdict W1 "/webmail/" "the page, with the policy of the client and that of the panel" "it is not" shows_the_page
  verdict W1 "a letter written there" "sent, and it arrives" "it does not" \
    is_sent_from_the_page box@alpha.test
  verdict W1 "the penalty of dovecot" "gone" "it is not" has_no_penalty
  works_as_before M3
  verdict B1 "the client under keel $BEFORE again" "it ends and is not started over and over" \
    "it is not so" gives_up_on_the_release_before
  verdict B1 "the signer as the agent of keel $BEFORE sees it" \
    "no doubt about it, so that agent keeps the table of who signs" "it doubts" \
    leaves_no_doubt_to_the_release_before
  verdict B1 "the client once keel $AFTER is back" "it starts, and the session with it" "it does not" \
    is_back
}

host_name
scenario | tee -a out/results.txt
