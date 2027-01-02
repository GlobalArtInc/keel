#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

BEFORE=${STAND_BEFORE:-}

usage() {
  cat <<EOT
usage: sending-update.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it what it puts beside
update.sh, and sending-lib.sh, webmail-lib.sh and client.py.

The release \$STAND_BEFORE, whose mailboxes only receive, is installed with the product panel. Two
accounts get two mailboxes each. Then it is updated to the keel of this tree and the unfinished row
Mail of the components is turned on.

It says that letters arrive before the update, after it, while Mail is being finished and after that,
that the panel writes the map of the senders by itself, that the row Mail is unfinished until then, and
that the mailboxes made before the update send from mail programs after it and their letters are signed,
that a user of the system, whom that release lets in, is let in nowhere once Mail is finished, that IMAP is
silent no longer than dovecot restarts meanwhile, that these mailboxes are read in the browser after it, and
that an update restarts the mail client of the browser and keeps its sessions.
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

SILENCE=8000
WATCH=

expect_delivered() {
  mail_of_a
  if delivered "$PROMPT"; then
    ok "$1" "$2" "delivered in $SPENT s"
  else
    fail "$1" "$2" "not delivered in $PROMPT s"
  fi
}
publishes_what_the_panel_made() {
  local domain file selector
  run_fact apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends \
    bind9 bind9-dnsutils python3-dkim openssl || return 1
  for domain in alpha.test beta.test; do
    printf 'zone "%s" { type master; file "/etc/bind/db.%s"; };\n' "$domain" "$domain" \
      >>/etc/bind/named.conf.local
  done
  file=$(compgen -G "$KEYS/alpha.test_*.key") || return 1
  selector=${file##*_}
  rm -f /etc/resolv.conf
  printf 'nameserver 127.0.0.1\n' >/etc/resolv.conf
  publish alpha.test "${selector%.key}"
}
has_both_keys() { compgen -G "$KEYS/alpha.test_*.key" && compgen -G "$KEYS/beta.test_*.key"; }
only_receives() { has_no_sending && [ -z "$(listeners)" ]; }
has_all_senders() { [ "$(wc -l <"$SENDERS")" = 8 ]; }
watches_imap() {
  touch work/watching
  python3 -I client.py silence work/watching >work/silence 2>>"$STAND_LOG" &
  WATCH=$!
}
was_silent_for_a_restart() {
  rm -f work/watching
  wait "$WATCH" || return 1
  echo "IMAP was silent for $(cat work/silence) ms at most"
  [ "$(cat work/silence)" -le "$SILENCE" ]
}
has_another_process() {
  local now
  now=$(client_process)
  [ "$now" != 0 ] && [ "$now" != "$1" ]
}
updates_the_client() {
  local before
  before=$(client_process)
  asks_for_the_update && eventually 180 has_another_process "$before" && eventually 60 is_updated \
    && [ "$(readlink "/proc/$(client_process)/exe")" = "/opt/keel/versions/$AFTER/keel" ]
}

scenario() {
  AFTER=$(cat channel/version)
  must P1 "keel $BEFORE with the product panel" "installed" "it is not" installs_the_release_before \
    || { shows_the_end_of_the_installer >&2; return 0; }
  people
  must P2 "two accounts with two mailboxes each" "made by the panel" "they are not" \
    boxes_with_aliases || return 0
  verdict P3 "the server of that release" "nobody sends with a password" "somebody does" only_receives
  verdict P3 "its row Mail" "on, nothing to install" "it is not" eventually 90 shows_on
  must P3 "a user of the system with a password" "made" "it is not" someone_of_the_system || return 0
  verdict P3 "the same user over IMAP" "let in, and PAM is asked about the mailboxes too" \
    "it is not so" asks_pam_first
  expect_delivered M1 "a letter before the update"

  must P4 "the update to keel $AFTER" "it runs" "it does not" updates || return 0
  expect_delivered M2 "a letter after the update"
  verdict P5 "the map of the senders" "written by the panel with the eight addresses" "it is not" \
    eventually 90 has_all_senders
  verdict P5 "the services of the mail programs" "not there yet" "they are" only_receives
  verdict P5 "the row Mail after the update" "unfinished, with a button that finishes it" \
    "it is not" eventually 90 is_unfinished

  watches_imap
  finished F1 "" || { rm -f work/watching; return 0; }
  verdict F1 "IMAP during that task" "silent for $((SILENCE / 1000)) s at most, a restart of dovecot" \
    "silent for longer" was_silent_for_a_restart
  verdict F2 "the row Mail" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict F2 "the services of the mail programs" "465 and 587 listen" \
    "they are not" has_sending
  must F3 "the certificate of the mail" "one file with its key" "it is not" knows_the_certificate \
    || return 0
  works_from_mail_programs F3
  must G1 "the keys of the domains made before the update" "made by the panel within 5 minutes" \
    "they are not" eventually 300 has_both_keys || return 0
  must G1 "their records in a BIND of root" "placed" "they are not" publishes_what_the_panel_made \
    || return 0
  must G2 "the same domains" "in the signing table within 7 minutes" "they are not" \
    eventually 420 both_sign || return 0
  eventually 30 sends 465 box@alpha.test box@alpha.test box@beta.test && sleep 6
  expect_signed_from G3 "a letter of a mailbox over 465" alpha.test \
    465 box@alpha.test box@alpha.test box@beta.test
  expect_signed_from G3 "a letter of its alias over 587" alpha.test \
    587 box@alpha.test info@alpha.test box@beta.test
  expect_refused F4 "the address of another mailbox" \
    553 587 box@alpha.test desk@alpha.test box@beta.test
  expect_kept_out F4
  verdict F4 "IMAP on 993" "the same certificate, and the five folders with their use, subscribed" \
    "it is not" has_the_folders box@beta.test
  expect_delivered M3 "a letter of a program after that"
  must W1 "a mailbox made before the update, at the page of the panel" "signed in" "it is not" \
    signs_in_the_browser box@beta.test || return 0
  verdict W1 "/webmail/" "the page, with the policy of the client alone" "it is not" shows_the_page
  verdict W2 "an update while the client runs" "it restarts the client too" "it does not" \
    updates_the_client
  verdict W2 "the session of the browser after it" "it goes on" "it does not" eventually 30 is_signed_in
  expect_delivered M4 "a letter after that update"
  verdict F5 "a second Turn on" "no task, and nothing changes" "it changes something" repeats_quietly
  verdict F5 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing
}

host_name
scenario | tee -a out/results.txt
