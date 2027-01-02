# shellcheck shell=bash
# shellcheck disable=SC2034
SENDERS=/etc/postfix/keel/keel-panel-senders
SENDS=/etc/postfix/keel/submission-ready
OWN_SENDS=/etc/postfix/keel/own-submission
PAIR=/etc/ssl/keel/keel-panel-mail.pem
DROP_IN=/etc/dovecot/conf.d/90-keel-panel.conf
CLIENT_CONFIG=/etc/keel-webmail
WAY_OUT=keel-webmail-submit
SUBMIT_SOCKET=/run/keel-mail/submit.sock
SILENCE=4000
WATCH=
SAID=
HEADERS=
declare -A OWNERS PASSWORDS

mailbox_of() {
  local domain=$1 id=$2 name=$3 alias=$4
  PASSWORDS[$name@$domain]=$(openssl rand -hex 16)
  made hosting.mail.mailbox.create "domain=$id" "local=$name" \
    "password=${PASSWORDS[$name@$domain]}" quota=64 "aliases=[\"$alias\"]" \
    && eventually 60 grep -q "^$name@$domain:" /etc/dovecot/keel/keel-panel-passwd
}
boxes_with_aliases() {
  local domain id
  for domain in alpha.test beta.test; do
    OWNERS[$domain]=$(made keel.account.create kind=user) || return 1
    id=$(made hosting.mail.domain.create "name=$domain" "account=${OWNERS[$domain]}") || return 1
    mailbox_of "$domain" "$id" box info && mailbox_of "$domain" "$id" desk sales || return 1
  done
}
expect_delivered() {
  mail_of_a
  if delivered "$PROMPT"; then
    ok "$1" "$2" "delivered in $SPENT s"
  else
    fail "$1" "$2" "not delivered in $PROMPT s"
  fi
}
watches_imap() {
  touch work/watching
  python3 -I client.py silence work/watching >work/silence 2>>"$STAND_LOG" &
  WATCH=$!
}
time_of_the_last_stop() {
  journalctl -u dovecot.service -o short-unix --no-pager \
    | awk '/: Stopping dovecot/ { from = $1 } /: Stopped dovecot/ { took = $1 - from } END { printf "%d", took * 1000 }'
}
was_silent_for_a_restart() {
  local stop
  rm -f work/watching
  wait "$WATCH" || return 1
  stop=$(time_of_the_last_stop) && [ -n "$stop" ] || return 1
  echo "IMAP was silent for $(cat work/silence) ms at most, $stop ms of them while dovecot stopped"
  [ "$(cat work/silence)" -le $((stop + SILENCE)) ]
}

knows_the_certificate() { openssl x509 -in "$PAIR" -out work/server.crt; }

as_a_program() {
  case $2 in
    unix) as_the_client python3 -I -c "$(<client.py)" "$@" ;;
    *) python3 -I client.py "$@" ;;
  esac
}
send() {
  local way=$1 login=$2 from=$3
  shift 3
  letter "$1" <<<"${HEADERS:-From: $from}"
  SAID=$(STAND_PASSWORD=${PASSWORD:-${PASSWORDS[$login]:-none}} \
    as_a_program send "$way" "$login" "$from" "$@" <work/letter 2>&1)
  log "+ $way as $login, from <$from> to $1 and $(($# - 1)) more, letter $NUMBER: $SAID"
}
sends() { send "$@" && [[ $SAID == 250* ]]; }
is_refused() {
  local code=$1
  shift
  send "$@" && [[ $SAID == "$code "* ]]
}
expect_sent() {
  local number=$1 what=$2
  shift 2
  if ! sends "$@"; then
    fail "$number" "$what" "refused: ${SAID##*$'\n'}"
  elif ! delivered "$PROMPT"; then
    fail "$number" "$what" "taken and not delivered in $PROMPT s"
  else
    ok "$number" "$what" "taken and delivered in $SPENT s"
  fi
}
expect_refused() {
  local number=$1 what=$2
  shift 2
  if is_refused "$@"; then
    ok "$number" "$what" "refused: $SAID"
  else
    fail "$number" "$what" "not refused with $1: ${SAID##*$'\n'}"
  fi
}

expect_signed_from() {
  local number=$1 what=$2 domain=$3
  shift 3
  if sends "$@"; then
    expect_signed "$number" "$what" "$domain" "$(held_selector "$domain")"
  else
    fail "$number" "$what" "refused: ${SAID##*$'\n'}"
  fi
}
held_selector() { awk -v row="box:$1" '$1 == row { print $2 }' "$TABLE"; }
both_sign() { [ -n "$(held_selector alpha.test)" ] && [ -n "$(held_selector beta.test)" ]; }

reads_mail() {
  local login=$1
  STAND_PASSWORD=${PASSWORDS[$login]} python3 -I client.py folders "$login" >work/folders 2>&1
}
has_the_folders() {
  local name
  reads_mail "$1" || { cat work/folders; return 1; }
  cat work/folders
  for name in Drafts Sent Junk Trash Archive; do
    grep '^list ' work/folders | grep -F "\\$name" | grep -qE " \"?$name\"?\$" \
      && grep '^lsub ' work/folders | grep -qE " \"?$name\"?\$" || return 1
  done
}
listeners() { ss -Hlnt | awk '{ print $4 }' | grep -E ':(465|587)$' | sort -u; }
someone_of_the_system() {
  PASSWORDS[anna]=$(openssl rand -hex 16)
  useradd --create-home --shell /bin/bash anna && chpasswd <<<"anna:${PASSWORDS[anna]}"
}
is_let_in() {
  STAND_PASSWORD=${PASSWORDS[$1]} python3 -I client.py enter "$1" >work/enter 2>&1
}
is_kept_out() { ! is_let_in "$1" && grep -F AUTHENTICATIONFAILED work/enter; }
questions_to_pam() {
  journalctl --sync
  journalctl -q --no-pager -o cat | grep -cF 'pam_unix(dovecot:auth)'
}
asks_pam_first() {
  local before
  before=$(questions_to_pam)
  is_let_in box@alpha.test && is_let_in anna && [ "$(questions_to_pam)" -gt "$before" ]
}
leaves_pam_alone() {
  local before
  before=$(questions_to_pam)
  is_let_in box@alpha.test && is_kept_out anna && [ "$(questions_to_pam)" = "$before" ]
}
expect_kept_out() {
  local number=$1
  verdict "$number" "a user of the system with the right password over IMAP" \
    "refused, a mailbox is let in, and PAM is asked about neither" "it is not so" leaves_pam_alone
  expect_refused "$number" "the same user over 465" 535 465 anna box@alpha.test box@beta.test
  expect_refused "$number" "the same user over 587" 535 587 anna box@alpha.test box@beta.test
}
listens_no_more() { [ -z "$(listeners)" ]; }
listens_as_told() {
  listeners
  listeners | grep -q ':465$' && listeners | grep -q ':587$'
}
has_a_way_out() {
  rights "$SUBMIT_SOCKET" 'keel-webmail:keel-webmail 600' && is_running "$WAY_OUT.socket" \
    && grep -xF "smtp_socket: $SUBMIT_SOCKET" "$CLIENT_CONFIG/config.yaml" \
    && [ -e "$CLIENT_CONFIG/sends" ] && [ ! -e "$CLIENT_CONFIG/reads-only" ]
}
has_no_way_out() {
  local path
  for path in "$SUBMIT_SOCKET" "$CLIENT_CONFIG/sends" "/etc/systemd/system/$WAY_OUT.socket" \
    "/etc/systemd/system/$WAY_OUT.service"; do
    [ ! -e "$path" ] || { echo "$path is there"; return 1; }
  done
  ! systemctl is-active "$WAY_OUT.socket" "$WAY_OUT.service" | grep -x active
}
only_reads() { [ -e "$CLIENT_CONFIG/reads-only" ] && ! grep -F smtp_socket "$CLIENT_CONFIG/config.yaml"; }
has_sending() {
  [ "$(grep -c 'syslog_name=postfix/keel-' "$MASTER_CF")" = 3 ] && listens_as_told \
    && [ -e "$SENDS" ] && [ ! -e "$OWN_SENDS" ] && has_a_way_out
}
has_no_sending() {
  ! grep -F keel-submit "$MASTER_CF" && [ ! -e "$SENDS" ] && has_no_way_out
}
works_from_mail_programs() {
  local number=$1
  expect_sent "$number" "a mailbox over 465 with the method LOGIN, to another domain" \
    465 box@alpha.test box@alpha.test box@beta.test
  expect_sent "$number" "the same mailbox over 587 as its alias" \
    587 box@alpha.test info@alpha.test box@beta.test
}
