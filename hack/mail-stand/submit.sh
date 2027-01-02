#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOT
usage: submit.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, mail.sh,
sending-lib.sh, webmail-lib.sh, client.py and bin/ with the keel binary of this tree and the directory deploy.

install.sh installs keel with the products dns and panel. Two accounts own alpha.test and beta.test, each
with a zone, a hosting user and the mailboxes box and desk, whose aliases are info and sales. client.py
sends as a mail program does. Every signature is checked by dkimverify, which takes the key from the BIND
of the panel.

It says that a letter over 465 and 587 is signed, from an alias too, that a letter whose From is not one
address of the mailbox is refused, that a letter with a zero byte is refused, that no setting of main.cf
takes the signer out of the way, that the 201st recipient of an hour is put off and the panel names the
mailbox, that another limit is taken over, that a letter written at the page of the panel and one over the socket of
its client are held to the same rules, signed and counted together with those over 587, that letters are put off while the signer is stopped and those
of a site are not, that an open connection of a suspended account sends nothing more, and that a letter
which waited for dovecot arrives soon after the next change of a mailbox.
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
# shellcheck source=hack/mail-stand/webmail-lib.sh
. ./webmail-lib.sh

person() {
  local user=$1 domain=$2
  OWNERS[$domain]=$(made keel.account.create kind=user) || return 1
  made dns.zone.create "name=$domain" "account=${OWNERS[$domain]}" || return 1
  made hosting.user.create "name=$user" "account=${OWNERS[$domain]}" || return 1
  DOMAINS[$domain]=$(made hosting.mail.domain.create "name=$domain" "account=${OWNERS[$domain]}") \
    || return 1
  mailbox_of "$domain" "${DOMAINS[$domain]}" box info \
    && mailbox_of "$domain" "${DOMAINS[$domain]}" desk sales && eventually 60 getent passwd "$user"
}
persons() { person site-a alpha.test && person site-b beta.test; }
installed() {
  PRODUCTS=dns,panel
  must P1 "install.sh with the products dns and panel" "it ends well" "it does not" \
    install_keel bin/deploy/install.sh --binary "$PWD/bin/keel" || return 1
  must P2 "the BIND of the panel" "it is the resolver of the server" "it is not" asks_bind || return 1
  must P3 "two accounts, each with a zone, a user, a mail domain and two mailboxes" \
    "made by the panel" "they are not" persons || return 1
  must P4 "the certificate of the mail" "one file with its key" "it is not" knows_the_certificate \
    || return 1
  must P5 "both domains" "in the signing table within 5 minutes" "they are not" \
    eventually 300 both_sign || return 1
}

is_signed_by_now() {
  sends 465 box@alpha.test box@alpha.test box@beta.test && delivered "$PROMPT" \
    && is_signed_by alpha.test "$(held_selector alpha.test)"
}
signed() {
  takes_effect S1 "the first letters of a mailbox" is_signed_by_now
  expect_signed_from S2 "a mailbox over 465" alpha.test 465 box@alpha.test box@alpha.test box@beta.test
  expect_signed_from S2 "the same mailbox over 587" alpha.test \
    587 box@alpha.test box@alpha.test box@beta.test
  expect_signed_from S2 "its alias over 465" alpha.test 465 box@alpha.test info@alpha.test box@beta.test
  expect_signed_from S2 "its alias over 587" alpha.test 587 box@alpha.test info@alpha.test box@beta.test
  expect_signed_from S2 "a mailbox of the other domain" beta.test \
    587 desk@beta.test sales@beta.test box@alpha.test
  for HEADERS in 'From: "box@beta.test" <Info@ALPHA.test>' 'From: <box@alpha.test>' \
    'From: J. R. Box <box+news@alpha.test>' 'From: "Box, the \"first\" (one)" <box@alpha.test>' \
    'From: =?UTF-8?B?0J/QtdGC0YDQvtCyLCDQmNCy0LDQvQ==?= <box@alpha.test>' \
    $'From: Ящик\n <box@alpha.test>'; do
    expect_signed_from S3 "a letter with ${HEADERS//$'\n'/}" alpha.test \
      587 box@alpha.test box@alpha.test box@beta.test
  done
  HEADERS=
}

expect_wrong_from() {
  local number=$1 what=$2
  HEADERS=$3
  expect_refused "$number" "$what" 554 465 box@alpha.test box@alpha.test box@beta.test
  HEADERS=
}
gets_the_own_from() {
  local status=0
  HEADERS='X-Stand: none'
  sends 465 box@alpha.test info@alpha.test box@beta.test || status=1
  HEADERS=
  [ "$status" = 0 ] && delivered "$PROMPT" && headers | grep -xF 'From: info@alpha.test'
}
from_another_machine() {
  postconf -e 'local_header_rewrite_clients ='
  run_fact systemctl reload postfix.service
  expect_wrong_from F4 "no From, as from another machine" 'X-Stand: none'
  postconf -X local_header_rewrite_clients
  run_fact systemctl reload postfix.service
}
refuses_the_rest() {
  local name
  expect_wrong_from F1 "From of the neighbour in the domain" 'From: desk@alpha.test'
  expect_wrong_from F1 "From of the alias of the neighbour" 'From: sales@alpha.test'
  expect_wrong_from F2 "From of another domain of the server" 'From: box@beta.test'
  expect_wrong_from F2 "From of a domain the server does not have" 'From: box@example.org'
  expect_wrong_from F3 "two From, the own one first" $'From: box@alpha.test\nFrom: box@beta.test'
  expect_wrong_from F3 "two From, the other one with a space before the colon" \
    $'From: box@alpha.test\nFrom : box@beta.test'
  expect_wrong_from F3 "two addresses in one From" 'From: box@alpha.test, desk@alpha.test'
  expect_wrong_from F3 "a From that hides its address from the signer behind comments" \
    'From: ()"((x)" <desk@alpha.test> (" "" <box@alpha.test>)'
  expect_wrong_from F3 "the own address with a comment behind it" 'From: box@alpha.test (desk)'
  expect_wrong_from F3 "another address behind an escaped quote" \
    'From: "x\" <desk@alpha.test>, \"" <box@alpha.test>'
  expect_wrong_from F3 "another address on a folded line" $'From: box@alpha.test\n <desk@alpha.test>'
  expect_wrong_from F4 "an empty From" 'From:'
  verdict F4 "no From, from this machine" "postfix writes the address of the envelope, checked already" \
    "it does not" gets_the_own_from
  from_another_machine
  expect_wrong_from F5 "From of another domain with X-Keel-Origin of root" \
    $'X-Keel-Origin: 0\nFrom: box@beta.test'
  for name in Sender Resent-From; do
    expect_wrong_from F7 "$name of the neighbour" $'From: box@alpha.test\n'"$name: desk@alpha.test"
    expect_wrong_from F7 "two $name" \
      $'From: box@alpha.test\n'"$name: box@alpha.test"$'\n'"$name: box@alpha.test"
    HEADERS=$'From: box@alpha.test\n'"$name: \"Box\" <info@alpha.test>"
    expect_signed_from F7 "$name of the own alias" alpha.test \
      465 box@alpha.test box@alpha.test box@beta.test
  done
  HEADERS=
  expect_signed_from F6 "the mailbox after all that" alpha.test \
    465 box@alpha.test box@alpha.test box@beta.test
}

is_refused_with_a_zero() {
  letter box@beta.test <<<"$1"
  SAID=$(STAND_PASSWORD=${PASSWORDS[box@alpha.test]} \
    python3 -I client.py spoilt 465 box@alpha.test box@beta.test <work/letter 2>&1)
  log "+ a letter with a zero byte, $1: $SAID"
  [[ $SAID =~ ^55[04]\  ]]
}
passes_without_the_zero() {
  letter box@beta.test <<<'From: box@alpha.test'
  STAND_PASSWORD=${PASSWORDS[box@alpha.test]} \
    python3 -I client.py spoilt 465 box@alpha.test box@beta.test <work/letter | grep '^250 '
}
zero_bytes() {
  verdict Z1 "a From cut by a zero byte before another address" "refused" "it is not" \
    is_refused_with_a_zero 'From: <box@alpha.test>%00 <desk@alpha.test>'
  verdict Z1 "a zero byte in another header" "refused" "it is not" \
    is_refused_with_a_zero $'From: box@alpha.test\nX-Stand: a%00b'
  verdict Z1 "the same letter without one" "taken" "it is not" passes_without_the_zero
}

inherits_nothing_of_main_cf() {
  postconf -e 'receive_override_options = no_milters' 'smtpd_proxy_filter = 127.0.0.1:11998' \
    'smtpd_milter_maps = static:DISABLE' 'milter_connect_macros = j' 'milter_mail_macros = i'
  run_fact systemctl reload postfix.service
  expect_wrong_from M1 "From of the neighbour while main.cf keeps filters away from smtpd" \
    'From: desk@alpha.test'
  expect_signed_from M1 "the mailbox meanwhile" alpha.test \
    587 box@alpha.test box@alpha.test box@beta.test
  postconf -X receive_override_options smtpd_proxy_filter smtpd_milter_maps milter_connect_macros \
    milter_mail_macros
  run_fact systemctl reload postfix.service
}

says_of_a_recipient() {
  SAID=$(STAND_PASSWORD=${PASSWORDS[desk@beta.test]} \
    python3 -I client.py recipient 587 desk@beta.test "$1" 2>&1)
  log "+ RCPT $1: $SAID"
  [[ $SAID == "$2 "* ]]
}
counts_every_recipient() {
  local line
  says_of_a_recipient 'TO:<box@alpha.test>' 250 || return 1
  says_of_a_recipient 'TO:box@alpha.test' 250 && says_of_a_recipient 'TO: box+a@alpha.test ' 250 \
    || return 1
  for line in 'TO:<box..x@alpha.test>' 'TO:<box @alpha.test>' 'TO:<box@alpha.test' \
    'TO:<box@[127.0.0.1]>' 'TO:box@[0127.0.0.1]' 'TO:box@alpha.test,desk@alpha.test'; do
    says_of_a_recipient "$line" 501 || return 1
  done
}
has_one_counter() {
  local found
  found=$(ps -o args= -p "$(processes | paste -sd,)")
  echo "$found"
  [ "$(grep -c 'rspamd_proxy' <<<"$found")" = 1 ]
}
fifty() {
  local first=$1
  seq -f 'desk+%g@beta.test' "$first" $((first + 49))
}
sends_two_hundred() {
  local first
  for first in 1 51 101 151; do
    # shellcheck disable=SC2046
    sends 587 desk@alpha.test desk@alpha.test $(fifty "$first") || return 1
  done
}
mailbox_id() {
  ctl hosting.mail.mailbox.list | jq -er --arg address "$1" '.data.data[] | select(.address == $address) | .id'
}
problem_names_desk() {
  local id
  id=$(mailbox_id desk@alpha.test) || return 1
  ctl notify.problem.list | tee -a "$STAND_LOG" | jq -e --arg id "$id" \
    '[.data.data[] | select(.key == "hosting.mail.mailbox.limited" and .clearedAt == null) | .subject] == [$id]'
}
sets_the_limit() { ctl settings.set key=hosting.mail.hourly_limit "value=$1" | jq -e 'has("data")'; }
limited() {
  verdict L1 "the process that counts the recipients" "one" "several" has_one_counter
  verdict L1 "a recipient the signer could not count" "refused by postfix" "it is not" \
    counts_every_recipient
  must L2 "200 recipients of one mailbox" "taken" "they are not" sends_two_hundred || return 0
  expect_refused L2 "the 201st" 451 587 desk@alpha.test desk@alpha.test box@beta.test
  verdict L2 "hosting.mail.sign.state" "it names the mailbox" "it does not" \
    state_is '.limited | map(.mailbox) == ["desk@alpha.test"]'
  expect_signed_from L3 "another mailbox of the domain then" alpha.test \
    587 box@alpha.test box@alpha.test box@beta.test
  verdict L4 "the problems of the panel" "the mailbox over its limit, within 5 minutes" \
    "it is not there" eventually 300 problem_names_desk
  must L5 "the limit of 300 in the settings" "saved" "refused" sets_the_limit 300 || return 0
  verdict L5 "the same mailbox" "it sends again within 5 minutes" "it does not" \
    eventually 300 sends 587 desk@alpha.test desk@alpha.test box@beta.test
}

is_signed_from_the_page() {
  is_sent_from_the_page box@alpha.test && is_signed_by beta.test "$(held_selector beta.test)" \
    && verifies "$LETTER"
}
sends_two_hundred_and_fifty() {
  local first
  for first in 1 51 101 151 201; do
    # shellcheck disable=SC2046
    sends 587 box@beta.test box@beta.test $(fifty "$first") || return 1
  done
}
sends_the_rest_over_the_socket() {
  # shellcheck disable=SC2046
  sends unix box@beta.test box@beta.test $(seq -f 'desk+%g@beta.test' 251 299)
}
is_put_off_at_the_page() { writes_at_the_page box@alpha.test && is_not_sent 503 try_later; }
from_the_browser() {
  must B1 "box@beta.test at the page of the panel" "signed in" "it is not" \
    signs_in_the_browser box@beta.test || return 0
  verdict B1 "a letter it writes there" "signed, and dkimverify takes the signature" "it is not" \
    is_signed_from_the_page
  expect_signed_from B2 "a mailbox over the socket of the client" alpha.test \
    unix box@alpha.test box@alpha.test box@beta.test
  expect_signed_from B2 "its alias over that socket" alpha.test \
    unix box@alpha.test info@alpha.test box@beta.test
  HEADERS='From: desk@alpha.test'
  expect_refused B3 "From of the neighbour over that socket" \
    554 unix box@alpha.test box@alpha.test box@beta.test
  HEADERS='From: box@beta.test'
  expect_refused B3 "From of another domain over that socket" \
    554 unix box@alpha.test box@alpha.test box@beta.test
  HEADERS=
  must B4 "250 recipients over 587 of the mailbox that wrote to one at the page" "taken" \
    "they are not" sends_two_hundred_and_fifty || return 0
  must B4 "49 more over the socket, the 300 of an hour" "taken" "they are not" \
    sends_the_rest_over_the_socket || return 0
  expect_refused B5 "the 301st over the socket" 451 unix box@beta.test box@beta.test desk@beta.test
  expect_refused B5 "the 301st over 587" 451 587 box@beta.test box@beta.test desk@beta.test
  verdict B5 "the 301st at the page" "503 with the code try_later" "it is not" is_put_off_at_the_page
}

sends_two_around() {
  local pid status=0
  rm -f work/first work/second
  letter box@beta.test <<<'From: box@alpha.test'
  STAND_PASSWORD=${PASSWORDS[box@alpha.test]} python3 -I client.py twice 465 box@alpha.test \
    box@beta.test work/first work/second <work/letter >work/twice 2>&1 &
  pid=$!
  eventually 60 test -e work/first && "$@" || status=1
  touch work/second
  wait "$pid"
  cat work/twice
  [ "$status" = 0 ] && [[ $(head -n 1 work/twice) == 250* ]]
}
second_answer() { tail -n 1 work/twice | grep -E "^$1 "; }
puts_off_the_next_letter() {
  sends_two_around systemctl stop "$UNIT" && second_answer 451
}
signer_is_away() {
  verdict W1 "the signer stopped while a connection is open" \
    "the next letter on it is put off with 451" "it is not" puts_off_the_next_letter
  expect_refused W1 "a new connection to 465 while the signer is stopped" \
    454 465 box@alpha.test box@alpha.test box@beta.test
  expect_refused W1 "a new connection to 587 while the signer is stopped" \
    454 587 box@alpha.test box@alpha.test box@beta.test
  expect_refused W1 "a new connection to the socket of the client while the signer is stopped" \
    454 unix box@alpha.test box@alpha.test box@beta.test
  mail_of_a
  expect_unsigned W2 "sendmail of a site meanwhile" "$BOUND"
  run_fact systemctl start "$UNIT"
  expect_signed_from W3 "a letter over 465 after that" alpha.test \
    465 box@alpha.test box@alpha.test box@beta.test
  mail_of_a
  expect_signed W3 "sendmail of a site after that" alpha.test "$(held_selector alpha.test)"
}

switch_account() {
  ctl "keel.account.$1" "id=${OWNERS[alpha.test]}" | jq -e '.data.changed'
}
has_senders() { [ "$(grep -c '@alpha.test ' "$SENDERS")" = "$1" ]; }
is_shut_out() { switch_account suspend && eventually 30 has_senders 0 && sleep 11; }
sends_no_more() { sends_two_around is_shut_out && second_answer '55[34]'; }
comes_back() { switch_account resume && eventually 30 has_senders 4; }
suspended() {
  verdict A1 "a connection opened before the account was suspended" \
    "the first letter is taken and the next one refused" "it is not so" sends_no_more
  must A2 "the account resumed" "its addresses are back" "they are not" comes_back || return 0
  eventually 30 sends 465 box@alpha.test box@alpha.test box@beta.test || true
  expect_signed_from A2 "its mailbox then" alpha.test 465 box@alpha.test box@alpha.test box@beta.test
}

changes_a_mailbox() {
  made hosting.mail.mailbox.edit "id=$(mailbox_id desk@beta.test)" quota=128 'aliases=["sales"]'
}
arrives_after_a_change() {
  run_fact postsuper -d ALL
  run_fact systemctl stop dovecot.service
  mail_of_a
  eventually 30 is_put_off || return 1
  run_fact systemctl start dovecot.service
  sleep 5
  is_put_off && changes_a_mailbox && eventually 75 arrived
}
waited_for_dovecot() {
  verdict Q1 "a letter that came while dovecot was down, after the next change of a mailbox" \
    "it arrives in 75 s" "it does not" arrives_after_a_change
}

scenario() {
  installed || return 0
  signed
  refuses_the_rest
  zero_bytes
  inherits_nothing_of_main_cf
  limited
  from_the_browser
  signer_is_away
  suspended
  waited_for_dovecot
}

host_name
scenario | tee -a out/results.txt
