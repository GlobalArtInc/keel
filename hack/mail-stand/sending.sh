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
on port 25 or without one, that a user of the system is let in nowhere, that nobody sends to another
server without a login, that an alias taken from a mailbox sends no more, that a suspended account sends
nothing and sends again once it is resumed, that the journal names a login refused over IMAP while its
connection is open and never holds the password, that a server an earlier release set up gets this by a
reload of dovecot, that the services of another program and the certificate
root gives dovecot are left alone and the client of the browser only reads beside such a service, that a configuration dovecot refuses is put back, that a second
setup changes nothing, and that nothing of keel listens on 465 and 587 after uninstall.sh.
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
OWN_TLS=/etc/dovecot/conf.d/11-stand.conf
NEAR=192.0.2.1
FAR=192.0.2.2
FAR_LETTERS=/var/tmp/stand-far

installed() {
  must P1 "install.sh with the product panel" "it ends well" "it does not" \
    install_keel bin/deploy/install.sh --binary "$PWD/bin/keel" || return 1
  must P2 "two accounts with two mailboxes each" "made by the panel" "they are not" \
    boxes_with_aliases || return 1
  must P3 "the certificate of the mail" "one file with its key" "it is not" knows_the_certificate \
    || return 1
  verdict P3 "the file of the key and the certificate" "root:root 0600" "other rights" \
    rights "$PAIR" 'root:root 600'
  verdict P4 "the services of the mail programs" "465, 587 and the socket of the mail client listen" \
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
  expect_sent S2 "a mailbox of the other domain over 587 as its alias" \
    587 desk@beta.test sales@beta.test box@alpha.test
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
  expect_refused D2 "no address at all" 554 465 box@alpha.test '' box@beta.test
  PASSWORD=wrong
  expect_refused D3 "a wrong password" 535 465 box@alpha.test box@alpha.test box@beta.test
  PASSWORD=
  expect_refused D4 "a login over 587 without TLS" \
    530 587-open box@alpha.test box@alpha.test box@beta.test
  expect_refused D5 "a login on port 25" 503 25 box@alpha.test box@alpha.test box@beta.test
  expect_refused D6 "465 without a login" 554 465 - box@alpha.test box@beta.test
  expect_refused D6 "587 without a login" 554 587 - box@alpha.test box@beta.test
  must D7 "a user of the system with a password" "made" "it is not" someone_of_the_system || return 0
  expect_kept_out D7
  verdict D7 "the same user once root sets skip = never" "let in over IMAP, and sends nothing" \
    "it is not so" lets_anna_in_when_root_says_so
  verdict D7 "a dovecot that does not include auth-system.conf.ext" \
    "the mailbox is let in and the user is not" "it is not so" works_without_the_file_of_pam
  expect_sent D8 "the owner after all that" 465 box@alpha.test box@alpha.test box@beta.test
}

has_another_server() {
  ip netns add far && ip link add stand0 type veth peer name far0 netns far \
    && ip address add "$NEAR/24" dev stand0 && ip link set stand0 up \
    && ip netns exec far ip address add "$FAR/24" dev far0 \
    && ip netns exec far ip link set far0 up || return 1
  install -d -o nobody -g nogroup -m 0700 "$FAR_LETTERS"
  systemd-run --quiet --unit=stand-far /usr/sbin/ip netns exec far \
    /usr/sbin/smtp-sink -u nobody -d "$FAR_LETTERS/letter." "$FAR:25" 16
  eventually 30 bash -c "exec 3<>/dev/tcp/$FAR/25" \
    && postconf -e "transport_maps = inline:{far.test=smtp:[$FAR]}" && systemctl reload postfix.service
}
reached_the_other_server() { grep -rlwF "Subject: $SUBJECT" "$FAR_LETTERS" | grep .; }
sends_out() {
  sends "$1" box@alpha.test box@alpha.test someone@far.test && eventually 60 reached_the_other_server \
    && grep -E '^X-Mail-Args:.*<box@alpha\.test>' "$(reached_the_other_server)"
}
beyond_the_server() {
  must R1 "another mail server on $FAR" "it listens" "it does not" has_another_server || return 0
  expect_refused R2 "a letter for it over 25 from outside" \
    454 25-outside - box@alpha.test someone@far.test
  expect_refused R2 "a letter for it over 465 without a login" \
    554 465 - box@alpha.test someone@far.test
  expect_refused R2 "a letter for it over 587 without a login" \
    554 587 - box@alpha.test someone@far.test
  verdict R3 "a letter of a mailbox for it over 465" "it reaches that server" "it does not" sends_out 465
  verdict R3 "a letter of a mailbox for it over 587" "it reaches that server" "it does not" sends_out 587
  postconf -X transport_maps
  systemctl reload postfix.service
}

aliases_become() {
  local id
  id=$(ctl hosting.mail.mailbox.list \
    | jq -er '.data.data[] | select(.address == "box@alpha.test") | .id') || return 1
  made hosting.mail.mailbox.edit "id=$id" quota=64 "aliases=$1"
}
has_sender() { grep -q "^$1 " "$SENDERS"; }
has_no_sender() { ! has_sender "$1"; }
addresses() {
  PASSWORD=${PASSWORDS[box@alpha.test]}
  expect_sent N1 "a login and an address in capital letters" \
    465 BOX@Alpha.Test Box@ALPHA.test box@beta.test
  PASSWORD=
  expect_sent N2 "the address of the mailbox with a tag after a plus" \
    587 box@alpha.test box+news@alpha.test box@beta.test
  expect_refused N2 "the address of another mailbox with a tag" \
    553 587 box@alpha.test desk+news@alpha.test box@beta.test
  must N3 "the alias info taken from its mailbox" "done" "refused" aliases_become '[]' || return 0
  verdict N3 "the map of the senders" "without the alias" "with it" \
    eventually 30 has_no_sender info@alpha.test
  eventually 30 is_refused 553 587 box@alpha.test info@alpha.test box@beta.test || true
  expect_refused N3 "that alias" 553 587 box@alpha.test info@alpha.test box@beta.test
  must N4 "the alias given back" "done" "refused" aliases_become '["info"]' || return 0
  verdict N4 "the map of the senders" "with the alias" "without it" \
    eventually 30 has_sender info@alpha.test
  eventually 30 sends 587 box@alpha.test info@alpha.test box@beta.test || true
  works_from_mail_programs N4
}

fingerprint() { openssl x509 -noout -fingerprint -sha256; }
shows_over_imap() {
  openssl s_client -connect 127.0.0.1:993 </dev/null 2>/dev/null | fingerprint >work/shown
  diff work/shown <(fingerprint <"$1")
}
has_a_certificate_of_root() {
  openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=own.stand.test \
    -keyout /etc/dovecot/stand.key -out /etc/dovecot/stand.crt || return 1
  printf 'ssl_server_%s = /etc/dovecot/stand.%s\n' cert_file crt key_file key >"$OWN_TLS"
  printf 'ssl_server {\n  cert_file = /etc/dovecot/stand.crt\n  key_file = /etc/dovecot/stand.key\n}\n' \
    >/etc/dovecot/stand-tls.conf
}
keeps_the_certificate_of_root() {
  set_up && eventually 30 shows_over_imap /etc/dovecot/stand.crt && ! grep ssl_server "$DROP_IN"
}
gives_the_pair_again() {
  rm "$OWN_TLS"
  set_up && eventually 30 shows_over_imap "$PAIR"
}
certificate_of_root() {
  must C1 "a certificate of root for dovecot" "made" "it is not" has_a_certificate_of_root || return 0
  verdict C1 "a setup once a file of conf.d names it" "993 shows that one" "it does not" \
    keeps_the_certificate_of_root
  works_from_mail_programs C1
  verdict C2 "a setup once root has taken it away" "993 shows the one of keel" "it does not" \
    gives_the_pair_again
  echo '!include /etc/dovecot/stand-tls.conf' >"$OWN_TLS"
  verdict C3 "a setup once a block of an included file names it" "993 shows that one" "it does not" \
    keeps_the_certificate_of_root
  verdict C4 "another setup" "it changes nothing" "it changes something" changes_nothing
  verdict C5 "a setup once root has taken it away again" "993 shows the one of keel" "it does not" \
    gives_the_pair_again
}

has_senders() { [ "$(grep -c "@$1 " "$SENDERS")" = "$2" ]; }
switch_account() {
  ctl "keel.account.$1" "id=${OWNERS[alpha.test]}" | jq -e '.data.changed'
}
suspended() {
  local reloads
  must A1 "keel.account.suspend of the account of alpha.test" "done" "refused" \
    switch_account suspend || return 0
  verdict A1 "the account of alpha.test is suspended" "its addresses leave the map of the senders" \
    "they stay" eventually 30 has_senders alpha.test 0
  eventually 30 is_refused 553 465 box@alpha.test box@alpha.test box@beta.test || true
  expect_refused A2 "its mailbox over 465" 553 465 box@alpha.test box@alpha.test box@beta.test
  expect_refused A2 "its alias over 587" 553 587 box@alpha.test info@alpha.test box@beta.test
  expect_refused A2 "its mailbox without an address" 554 587 box@alpha.test '' box@beta.test
  if reads_mail box@alpha.test; then
    fail A3 "its mailbox over IMAP" "it is opened"
  else
    ok A3 "its mailbox over IMAP" "refused"
  fi
  expect_sent A4 "a mailbox of the other account writes to it" \
    465 box@beta.test box@beta.test box@alpha.test
  reloads=$(dovecot_reloads)
  must A5 "keel.account.resume of that account" "done" "refused" switch_account resume || return 0
  verdict A5 "the account is resumed" "its four addresses are back in the map" "they are not" \
    eventually 30 has_senders alpha.test 4
  eventually 30 has_reloaded_since "$reloads" && sleep 1
  eventually 30 sends 465 box@alpha.test box@alpha.test box@beta.test || true
  works_from_mail_programs A5
}

arrives_after_the_restart() {
  echo '# of an earlier release' >>"$DROP_IN"
  run_fact systemctl stop dovecot.service
  smtp_from root box@beta.test box@alpha.test <<<'From: box@beta.test' && eventually 30 is_put_off
  run_fact systemctl reset-failed dovecot.service
  run_fact systemctl start dovecot.service
  is_put_off && set_up && grep -F 'restart dovecot.service' work/setup.log && eventually "$PROMPT" arrived
}
interrupted() {
  verdict L1 "a letter that came while dovecot was down, after a setup that restarts dovecot" \
    "it arrives in $PROMPT s" "it does not" arrives_after_the_restart
}

journal_of_dovecot() {
  journalctl --sync
  journalctl -q -b --no-pager -o cat -u dovecot.service
}
names_a_refusal_of() {
  journal_of_dovecot | grep -F 'Password mismatch' | grep -F "$1" | grep -F 127.0.0.1
}
names_a_refusal_at_once() {
  local login=$1 password client status=0
  password=$(openssl rand -hex 16)
  rm -f work/refused work/named
  STAND_PASSWORD=$password python3 -I client.py refused "$login" work/refused work/named \
    >work/wrong 2>&1 &
  client=$!
  eventually 30 test -e work/refused && eventually 10 names_a_refusal_of "$login" || status=1
  touch work/named
  wait "$client" || status=1
  cat work/wrong
  grep -F AUTHENTICATIONFAILED work/wrong || status=1
  if journalctl -q -b --no-pager -o cat | grep -F "$password"; then
    status=1
  fi
  return "$status"
}
is_of_an_earlier_release() {
  sed -i '/^auth_verbose = yes$/d' "$DROP_IN" && restarts_dovecot && ! doveconf -n | grep -F auth_verbose
}
says_the_reload() {
  "$KEEL" panel setup mail --check >work/check.log || return 1
  cat work/check.log
  grep -xF "to do: write $DROP_IN" work/check.log && grep -xF 'to do: reload dovecot.service' work/check.log
}
process_of_dovecot() { systemctl show --value --property MainPID dovecot.service; }
takes_the_line_by_a_reload() {
  local process session status=0
  process=$(process_of_dovecot)
  rm -f work/session-open
  STAND_PASSWORD=${PASSWORDS[desk@alpha.test]} python3 -I client.py stays desk@alpha.test \
    work/session-open >work/session 2>&1 &
  session=$!
  eventually 30 test -e work/session-open || status=1
  watches_imap
  set_up || status=1
  sleep 5
  rm -f work/watching
  wait "$WATCH" || status=1
  wait "$session" || status=1
  echo "IMAP was silent for $(cat work/silence) ms at most"
  [ "$(cat work/silence)" -le 1000 ] || status=1
  [ "$(process_of_dovecot)" = "$process" ] || status=1
  grep -xF '==> reload dovecot.service' work/setup.log && [ "$(grep -cx 'auth_verbose = yes' "$DROP_IN")" = 1 ] \
    && return "$status"
}
refusals_in_the_journal() {
  verdict V1 "a wrong password over IMAP" "the journal names the mailbox and the address at once, without the password" \
    "it does not" names_a_refusal_at_once desk@beta.test
  must V2 "the configuration of dovecot an earlier release wrote" "without the line of the log" "it is not" \
    is_of_an_earlier_release || return 0
  verdict V2 "the check of the setup" "it names the file and the reload" "it does not" says_the_reload
  verdict V2 "a setup" "dovecot reads the line by a reload, IMAP greets all along" "it is not so" \
    takes_the_line_by_a_reload
  note V2 "an IMAP session that was working then" "$(cat work/session)"
  verdict V3 "a wrong password over IMAP after that" "the journal names it at once, without the password" \
    "it does not" names_a_refusal_at_once box@beta.test
  verdict V3 "another setup" "it changes nothing" "it changes something" changes_nothing
  works_from_mail_programs V3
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
    && has_no_sending && [ -e "$OWN_SENDS" ] && only_reads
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
  postconf -M -X submissions/inet
  run_fact systemctl reload postfix.service
  eventually 30 bash -c '! ss -Hlnt | grep -q ":465 "'
  systemd-run --quiet --unit=stand-465 /usr/bin/python3 -I -m http.server --directory "$PWD/work" 465
  eventually 30 bash -c 'ss -Hlnt | grep -q ":465 "'
  verdict O3 "a setup once root took out the service on 465 and another program listens there" \
    "no service of keel stays in master.cf, and it says why" \
    "it is not" leaves_their_service
  mail_works_beside O3
  run_fact systemctl stop stand-465.service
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
  printf 'service stand {\n  executable = /bin/true\n  unix_listener %s {\n    mode = 0600\n  }\n}\n' \
    /var/spool/postfix/private/keel-auth >/etc/dovecot/conf.d/95-stand.conf
  sums >work/sums
  ! set_up && grep -F 'put /etc/postfix/master.cf back as it was' work/setup.log \
    && diff work/sums <(sums) && [ ! -e "$SENDS" ] || status=1
  rm /etc/dovecot/conf.d/95-stand.conf
  return "$status"
}
refuses_a_broken_dovecot() {
  local status=0
  printf 'no_such_setting_of_dovecot = yes\n' >/etc/dovecot/conf.d/95-stand.conf
  refuses_over no_such_setting_of_dovecot || status=1
  rm /etc/dovecot/conf.d/95-stand.conf
  return "$status"
}
refused() {
  verdict B0 "a setup while the configuration of dovecot is broken" "it changes nothing" \
    "it changes something" refuses_a_broken_dovecot
  verdict B1 "a setup whose configuration dovecot refuses beside that of root" "the three files are put back" \
    "they are not" puts_back
  verdict B2 "a setup after that" "the services of keel are back" "they are not" comes_back
  works_from_mail_programs B2
  verdict B3 "another setup" "it changes nothing" "it changes something" changes_nothing
}

sends_no_more() { has_no_sending && eventually 30 listens_no_more; }
after_the_end_of_keel() {
  verdict U1 "uninstall.sh" "it ends well" "it does not" bash bin/deploy/uninstall.sh --yes
  verdict U1 "the services of keel on 465 and 587 after that" "gone, and nobody listens there" \
    "they are not" sends_no_more
  if smtp_from root box@beta.test box@alpha.test <<<'From: box@beta.test' && delivered "$PROMPT"; then
    ok U1 "a letter that comes over port 25 after that" "delivered in $SPENT s"
  else
    fail U1 "a letter that comes over port 25 after that" "not delivered in $PROMPT s"
  fi
  verdict U1 "IMAP after that" "it opens the mailbox" "it does not" reads_mail box@beta.test
}

scenario() {
  installed || return 0
  mail_programs
  strangers
  beyond_the_server
  addresses
  suspended
  certificate_of_root
  interrupted
  refusals_in_the_journal
  beside_another_submission
  beside_another_program
  refused
  after_the_end_of_keel
}

host_name
scenario | tee -a out/results.txt
