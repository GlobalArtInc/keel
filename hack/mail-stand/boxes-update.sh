#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

BEFORE=${STAND_BEFORE:-}

usage() {
  cat <<EOT
usage: boxes-update.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it what it puts beside
sending-update.sh.

The release \$STAND_BEFORE, whose client of the browser knows one mailbox and no settings, is installed with
the product panel. Two accounts get two mailboxes each, somebody signs in at the page, and root lets postfix
send over another server by hand. Then it is updated to the keel of this tree and the unfinished row Mail of
the components is turned on.

It says that the update alone changes nothing of the mail: the configuration and the process of dovecot are
the ones of before, the session goes on, and letters are read and written at the page, arrive and are sent.
The panel shows Mail as unfinished. Once it is finished that person adds a second mailbox and writes from it
and from no address of somebody else, and not a byte of postfix has changed, the settings of root included.
A client that finds itself under the release before again works after the setup of that release, and the
second mailbox is there once this release has set the mail up anew.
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

relays_by_hand() {
  postconf -e 'relayhost = [relay.example.org]:587' 'smtp_sasl_auth_enable = yes' \
    'smtp_sasl_password_maps = static:stand:stand' 'smtp_tls_security_level = encrypt' \
    && printf '# the way out of this server\n' | tee -a "$MAIN_CF" "$MASTER_CF" \
    && systemctl reload postfix.service
}
files_of_postfix() {
  find /etc/postfix -type f -not -name '*.db' -not -path '/etc/postfix/keel/*' \
    -printf '%p %i %u:%g %m ' -exec sha256sum {} \; | sort
}
is_known() { is_kept && files_of_postfix >work/postfix-before; }
is_untouched() {
  diff work/postfix-before <(files_of_postfix) && grep -F 'relay.example.org' "$MAIN_CF"
}
runs_this_release() {
  [ "$(readlink "/proc/$(client_process)/exe")" = "/opt/keel/versions/$AFTER/keel" ]
}
goes_on_at_the_page() {
  eventually 30 is_signed_in && BOX=$(jq -er .box work/me.body) && opens "$SUBJECT"
}
says_of_several() {
  local boxes settings
  boxes=$(browse boxes /api/mailboxes) && settings=$(browse settings "/api/m/$BOX/settings") || return 1
  printf 'the mailboxes answer %s, %s in them and the ring %s; the settings answer %s' "$boxes" \
    "$(jq '.mailboxes | length' work/boxes.body)" "$(jq -r .ring work/boxes.body)" "$settings"
}
works_under_the_release_before() {
  local link=/opt/keel/bin/current now status=0
  now=$(readlink "$link") || return 1
  ln -sfn "/opt/keel/versions/$BEFORE/keel" "$link"
  systemctl restart "$CLIENT" || true
  set_up && eventually 15 signs_in_the_browser "$READER" && is_sent_from_the_page box@alpha.test || status=1
  ln -sfn "$now" "$link"
  return "$status"
}
is_whole_again() { set_up && eventually 15 has_both_in_another_browser; }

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
  must P3 "a relay root gives postfix by hand" "it is set" "it is not" relays_by_hand || return 0
  must P3 "a mailbox at the page of that release" "signed in" "it is not" \
    signs_in_the_browser "$READER" || return 0
  verdict P3 "a letter written there" "sent, and it arrives" "it does not" \
    is_sent_from_the_page box@alpha.test
  works_as_before M1
  must P3 "the configuration of the mail and the process of dovecot" "known" "they are not" is_known \
    || return 0

  must P4 "the update to keel $AFTER" "it runs" "it does not" updates || return 0
  verdict S1 "the row Mail after the update" "unfinished, with a button that finishes it" \
    "it is not" eventually 90 is_unfinished
  verdict S1 "the configuration of dovecot and postfix, and the process of dovecot" \
    "the ones of before the update" "they are not" is_the_same
  works_as_before M2
  verdict S2 "the client" "it runs from this release" "it does not" eventually 30 runs_this_release
  must S2 "the session of the browser, and a letter in it" "it goes on, and the letter opens" \
    "it does not" goes_on_at_the_page || return 0
  verdict S2 "a letter written there" "sent, and it arrives" "it does not" \
    is_sent_from_the_page box@alpha.test
  note S2 "further mailboxes and settings until Mail is finished" "$(says_of_several)"

  watches_imap
  finished F1 "" || { rm -f work/watching; return 0; }
  verdict F1 "IMAP during that task" "silent for $((SILENCE / 1000)) s at most beside the stop of dovecot" \
    "silent for longer" was_silent_for_a_restart
  verdict F2 "the row Mail" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict F2 "the files of postfix, the relay of root among them" "not written anew" "they are" is_untouched
  verdict F2 "the session of the browser, and a letter in it" "it goes on, and the letter opens" \
    "it does not" goes_on_at_the_page
  reads_several F3
  works_as_before M3
  verdict F4 "a second Turn on" "no task, and nothing changes" "it changes something" repeats_quietly
  verdict F4 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing
  verdict B1 "the client under keel $BEFORE again" "it works after the setup of that release" \
    "it does not" works_under_the_release_before
  verdict B1 "the setup once keel $AFTER is back" "both mailboxes are there again" "they are not" \
    is_whole_again
}

host_name
scenario | tee -a out/results.txt
