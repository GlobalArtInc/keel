#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOT
usage: sending.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, mail.sh,
sending-lib.sh, client.py and bin/ with the keel binary of this tree and the directory deploy.

install.sh installs keel with the product panel. Two accounts own alpha.test and beta.test, each with the
mailboxes box and desk, whose aliases are info and sales. client.py sends and reads as a mail program
does and trusts the certificate of the server alone.

It says that a mailbox sends over 465 and 587 from its address and its alias, and that nobody sends from
an address of somebody else, without an address, with a wrong password, over 587 without TLS, by a login
on port 25 or without one, that a user of the system is let in nowhere, that a suspended account sends
nothing and sends again once it is resumed, that the services of another program are left alone, that a
configuration dovecot refuses is put back, and that a second setup changes nothing.
EOT
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

# shellcheck source=hack/mail-stand/mail.sh
. ./mail.sh
# shellcheck source=hack/mail-stand/sending-lib.sh
. ./sending-lib.sh

OWN_SUBMISSION='submission inet n - y - - smtpd'
AUTH_OF_THE_PACKAGE=/etc/dovecot/conf.d/10-auth.conf

installed() {
  must P1 "install.sh with the product panel" "it ends well" "it does not" \
    install_keel bin/deploy/install.sh --binary "$PWD/bin/keel" || return 1
  must P2 "two accounts with two mailboxes each" "made by the panel" "they are not" \
    boxes_with_aliases || return 1
  must P3 "the certificate of the mail" "one file with its key" "it is not" knows_the_certificate \
    || return 1
  verdict P3 "the file of the key and the certificate" "root:root 0600" "other rights" \
    rights "$PAIR" 'root:root 600'
  verdict P4 "the services of the mail programs" "465 and 587 for everybody, 1587 for the server alone" \
    "they are not" has_sending
  verdict P4 "the row Mail of the components" "on, nothing to install" "it is not" \
    eventually 60 shows_on
  verdict P5 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing
}

has_larger_letters() {
  [ "$(postconf -h message_size_limit)" = 50000000 ] && [ "$(postconf -h mailbox_size_limit)" = 0 ]
}
large_letter() {
  BODY=$(head -c 12000000 /dev/zero | tr '\0' a | fold -w 76)
  sends 587 desk@alpha.test desk@alpha.test box@beta.test && eventually 60 arrived
}
mail_programs() {
  works_from_mail_programs S1
  expect_sent S2 "another mailbox over 1587 without TLS, from the server itself" \
    1587 desk@beta.test sales@beta.test box@alpha.test
  verdict S3 "the size of a letter in main.cf" "50 MB, and the mailboxes of the system take it" \
    "something else" has_larger_letters
  verdict S3 "a letter of 12 MB" "it arrives" "it does not" large_letter
  BODY=
  verdict S4 "IMAP on 993" "the same certificate, and the five folders with their use, subscribed" \
    "it is not" has_the_folders box@beta.test
}

restarts_dovecot() { systemctl restart dovecot.service && eventually 30 is_let_in box@alpha.test; }
lets_anna_in_when_root_says_so() {
  local status=0
  printf 'passdb pam {\n  skip = never\n}\n' >/etc/dovecot/conf.d/95-stand.conf
  restarts_dovecot && is_let_in anna || status=1
  sends 587 anna anna@mail.stand.test box@beta.test && status=1
  rm /etc/dovecot/conf.d/95-stand.conf
  restarts_dovecot && is_kept_out anna && return "$status"
}
works_without_the_file_of_pam() {
  local status=0
  grep '^!include auth-system.conf.ext' "$AUTH_OF_THE_PACKAGE" || return 1
  cp "$AUTH_OF_THE_PACKAGE" work/auth-of-the-package
  sed -i '/^!include auth-system.conf.ext/d' "$AUTH_OF_THE_PACKAGE"
  restarts_dovecot && is_kept_out anna || status=1
  cat work/auth-of-the-package >"$AUTH_OF_THE_PACKAGE"
  restarts_dovecot && is_kept_out anna && return "$status"
}
strangers() {
  expect_refused D1 "an address of another domain of the server" \
    553 465 box@alpha.test box@beta.test box@beta.test
  expect_refused D1 "the address of another mailbox of the same domain" \
    553 587 box@alpha.test desk@alpha.test box@beta.test
  expect_refused D1 "the alias of another mailbox" \
    553 587 box@alpha.test sales@alpha.test box@beta.test
  expect_refused D1 "an address that nobody has" \
    553 465 box@alpha.test nobody@alpha.test box@beta.test
  expect_refused D1 "the address of another mailbox over 1587" \
    553 1587 box@alpha.test desk@alpha.test box@beta.test
  expect_refused D2 "no address at all" 554 465 box@alpha.test '' box@beta.test
  PASSWORD=wrong
  expect_refused D3 "a wrong password" 535 465 box@alpha.test box@alpha.test box@beta.test
  PASSWORD=
  expect_refused D4 "a login over 587 without TLS" \
    530 587-open box@alpha.test box@alpha.test box@beta.test
  expect_refused D5 "a login on port 25" 503 25 box@alpha.test box@alpha.test box@beta.test
  expect_refused D6 "465 without a login" 554 465 - box@alpha.test box@beta.test
  expect_refused D6 "587 without a login" 554 587 - box@alpha.test box@beta.test
  expect_refused D6 "1587 without a login, from the server itself" \
    554 1587 - box@alpha.test box@beta.test
  must D7 "a user of the system with a password" "made" "it is not" someone_of_the_system || return 0
  expect_kept_out D7
  verdict D7 "the same user once root sets skip = never" "let in over IMAP, and sends nothing" \
    "it is not so" lets_anna_in_when_root_says_so
  verdict D7 "a dovecot that does not include auth-system.conf.ext" \
    "the mailbox is let in and the user is not" "it is not so" works_without_the_file_of_pam
  expect_sent D8 "the owner after all that" 465 box@alpha.test box@alpha.test box@beta.test
}

has_senders() { [ "$(grep -c "@$1 " "$SENDERS")" = "$2" ]; }
switch_account() {
  ctl "keel.account.$1" "id=${OWNERS[alpha.test]}" | jq -e '.data.changed'
}
suspended() {
  must A1 "keel.account.suspend of the account of alpha.test" "done" "refused" \
    switch_account suspend || return 0
  verdict A1 "the account of alpha.test is suspended" "its addresses leave the map of the senders" \
    "they stay" eventually 30 has_senders alpha.test 0
  eventually 30 is_refused 553 465 box@alpha.test box@alpha.test box@beta.test || true
  expect_refused A2 "its mailbox over 465" 553 465 box@alpha.test box@alpha.test box@beta.test
  expect_refused A2 "its alias over 587" 553 587 box@alpha.test info@alpha.test box@beta.test
  expect_refused A2 "its mailbox over 1587" 553 1587 box@alpha.test box@alpha.test box@beta.test
  expect_refused A2 "its mailbox without an address" 554 587 box@alpha.test '' box@beta.test
  if reads_mail box@alpha.test; then
    fail A3 "its mailbox over IMAP" "it is opened"
  else
    ok A3 "its mailbox over IMAP" "refused"
  fi
  expect_sent A4 "a mailbox of the other account writes to it" \
    465 box@beta.test box@beta.test box@alpha.test
  must A5 "keel.account.resume of that account" "done" "refused" switch_account resume || return 0
  verdict A5 "the account is resumed" "its four addresses are back in the map" "they are not" \
    eventually 30 has_senders alpha.test 4
  eventually 30 sends 465 box@alpha.test box@alpha.test box@beta.test || true
  works_from_mail_programs A5
}

asks_json() {
  "$KEEL" panel setup mail --check --json >work/check.json 2>>"$STAND_LOG"
  cat work/check.json
  jq -e "$1" work/check.json
}
says_own_submission() {
  asks_json '.refusal == null and .changes == [] and .notes[0].key == "own_submission"'
}
leaves_their_service() {
  without_sending "$MASTER_CF" >work/their-master
  set_up && grep -F own_submission work/setup.log && cmp work/their-master "$MASTER_CF" \
    && has_no_sending && [ -e "$OWN_SENDS" ]
}
comes_back() { set_up && has_sending; }
mail_works_beside() {
  if smtp_from root box@beta.test box@alpha.test <<<'From: box@beta.test' && delivered "$PROMPT"; then
    ok "$1" "a letter that comes over port 25 meanwhile" "delivered in $SPENT s"
  else
    fail "$1" "a letter that comes over port 25 meanwhile" "not delivered in $PROMPT s"
  fi
  verdict "$1" "IMAP meanwhile" "it opens the mailbox" "it does not" reads_mail box@beta.test
  verdict "$1" "the row Mail meanwhile" "on, nothing to install" "it is not" eventually 60 shows_on
}
beside_another_submission() {
  postconf -M "submission/inet=$OWN_SUBMISSION"
  verdict O1 "a setup once root has a submission of its own" \
    "only the services of keel leave master.cf, and it says why" "it is not" leaves_their_service
  verdict O1 "the check of the setup" "no refusal, the note own_submission" "something else" \
    says_own_submission
  verdict O1 "another setup" "it changes nothing" "it changes something" changes_nothing
  mail_works_beside O1
  postconf -M -X submission/inet
  run_fact systemctl reload postfix.service
  verdict O2 "a setup once root has taken it out" "the services of keel are back" "they are not" \
    comes_back
  works_from_mail_programs O2
}
beside_another_program() {
  local service
  for service in submissions submission 127.0.0.1:1587; do
    postconf -M -X "$service/inet"
  done
  run_fact systemctl reload postfix.service
  systemd-run --quiet --unit=stand-587 /usr/bin/python3 -I -m http.server --directory "$PWD/work" 587
  eventually 30 bash -c 'ss -Hlnt | grep -q ":587 "'
  verdict O3 "a setup while another program listens on 587" "master.cf gets no services, and it says why" \
    "it is not" leaves_their_service
  mail_works_beside O3
  run_fact systemctl stop stand-587.service
  verdict O4 "a setup once that program is gone" "the services of keel are back" "they are not" \
    comes_back
  works_from_mail_programs O4
}

sums() { sha256sum "$MASTER_CF" "$MAIN_CF" "$DROP_IN"; }
puts_back() {
  local status=0
  without_sending "$MASTER_CF" >work/older-master
  cat work/older-master >"$MASTER_CF"
  systemctl reload postfix.service
  eventually 30 listens_no_more || return 1
  echo '# of an earlier release' >>"$DROP_IN"
  rm -f "$SENDS"
  printf 'no_such_setting_of_dovecot = yes\n' >/etc/dovecot/conf.d/95-stand.conf
  sums >work/sums
  ! set_up && grep -F 'put /etc/postfix/master.cf back as it was' work/setup.log \
    && diff work/sums <(sums) && [ ! -e "$SENDS" ] || status=1
  rm /etc/dovecot/conf.d/95-stand.conf
  return "$status"
}
refused() {
  verdict B1 "a setup whose configuration dovecot refuses" "the three files are put back" \
    "they are not" puts_back
  verdict B2 "a setup after that" "the services of keel are back" "they are not" comes_back
  works_from_mail_programs B2
  verdict B3 "another setup" "it changes nothing" "it changes something" changes_nothing
}

keeps_sending() {
  verdict U1 "uninstall.sh" "it ends well" "it does not" bash bin/deploy/uninstall.sh --yes
  works_from_mail_programs U1
}

scenario() {
  installed || return 0
  mail_programs
  strangers
  suspended
  beside_another_submission
  beside_another_program
  refused
  keeps_sending
}

host_name
scenario | tee -a out/results.txt
