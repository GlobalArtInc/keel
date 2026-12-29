#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: inside.sh

Runs inside the throwaway Debian 13 machine as root; run.sh puts lib.sh, the unit
keel-mail-filter.service and signer/, the config files of the panel, beside it.

It installs Postfix, rspamd and BIND from Debian, applies those files as the setup of the
panel will, makes the keys and the signing table itself, publishes the DKIM records in BIND
for alpha.test and beta.test, and delivers to local mailboxes. site-a owns alpha.test and
site-b owns beta.test. Every signature is checked by dkimverify through that BIND.
EOF
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs work
export STAND_LOG=$PWD/out/logs/mail.log
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive

FILTER=keel-mail-filter
UNIT=$FILTER.service
SOCKET=/run/$FILTER/milter.sock
KEYS=/var/lib/keel-panel-dkim
TABLE=$KEYS/signers
MAIL=/var/mail/stand
PROMPT=15
BOUND=45
GTUBE='XJS*C4JDBQADN1.NSBN3*2IDNEN*GTUBE-STANDARD-ANTI-UBE-TEST-EMAIL*C.34X'
CONNECT='import socket, sys
socket.socket(socket.AF_UNIX).connect(sys.argv[1])'
SUBMIT='import smtplib, sys
with smtplib.SMTP("127.0.0.1", 25, timeout=30) as smtp:
    smtp.sendmail(sys.argv[1], [sys.argv[2]], sys.stdin.buffer.read())'

NUMBER=0
SUBJECT=
BODY=
LETTER=
STARTED=0
SPENT=0
SERIAL=0
PROCESSES=
STARTED_IN=

programs() {
  cloud-init status --wait >>"$STAND_LOG" 2>&1 || true
  hostnamectl set-hostname mail.stand.test
  printf '127.0.1.1 mail.stand.test mail\n' >>/etc/hosts
  debconf-set-selections <<EOF
postfix postfix/main_mailer_type select Internet Site
postfix postfix/mailname string mail.stand.test
EOF
  run_fact apt-get -o DPkg::Lock::Timeout=300 update -q
  run_fact apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends \
    postfix rspamd bind9 bind9-dnsutils python3-dkim openssl
  run_fact systemctl disable --now rspamd.service
}

people() {
  local name
  for name in site-a site-b; do
    useradd --create-home --shell /bin/bash "$name"
  done
  useradd --system --user-group --no-create-home --shell /usr/sbin/nologin keel
  useradd --system --user-group --no-create-home --home-dir "/var/lib/$FILTER" \
    --shell /usr/sbin/nologin "$FILTER"
  install -d -o root -g "$FILTER" -m 0750 "$KEYS"
}

mailboxes() {
  install -d -o 5000 -g 5000 -m 0700 "$MAIL"
  postconf -e 'virtual_mailbox_domains = alpha.test, beta.test' \
    "virtual_mailbox_base = $MAIL" \
    'virtual_mailbox_maps = inline:{ { box@alpha.test = alpha/ }, { box@beta.test = beta/ } }' \
    'virtual_uid_maps = static:5000' 'virtual_gid_maps = static:5000'
}

signer() {
  local since
  install -d -m 0755 "/etc/$FILTER" /etc/postfix/keel
  install -m 0644 signer/rspamd.conf signer/sign.lua "/etc/$FILTER/"
  install -m 0644 "$UNIT" /etc/systemd/system/
  run_fact systemctl daemon-reload
  since=$(date +%s%N)
  run_fact systemctl enable --now "$UNIT"
  STARTED_IN=$((($(date +%s%N) - since) / 1000000))
}

local_mail() {
  install -m 0644 signer/keel-panel-origin /etc/postfix/keel/
  cat signer/master.cf >>/etc/postfix/master.cf
  postconf -P -e pickup/unix/cleanup_service_name=keel-cleanup
  run_fact postfix check
  run_fact systemctl restart postfix.service
  run_fact postconf -P
}

make_key() {
  local file=$KEYS/$1_$2.key
  openssl genrsa -out work/new.key 2048 2>>"$STAND_LOG"
  install -o root -g "$FILTER" -m 0640 work/new.key "$file.new"
  mv -f "$file.new" "$file"
}
public_key() { openssl pkey -in "$KEYS/$1_$2.key" -pubout -outform DER | base64 -w0; }

zone() {
  local domain=$1 file selector
  printf '@ 1 IN SOA ns hostmaster %s 60 60 60 1\n@ 1 IN NS ns\nns 1 IN A 127.0.0.1\n' "$SERIAL"
  for file in "$KEYS/${domain}"_*.key; do
    selector=${file##*_}
    selector=${selector%.key}
    printf '%s._domainkey 1 IN TXT ( "v=DKIM1; k=rsa; p="\n' "$selector"
    public_key "$domain" "$selector" | fold -w 200 | sed -e 's/.*/"&"/'
    printf '\n)\n'
  done
}
record_is_out() {
  local seen
  seen=$(dig +short +tcp @127.0.0.1 TXT "$2._domainkey.$1" | tr -d '" \n')
  [ "$seen" = "v=DKIM1;k=rsa;p=$(public_key "$1" "$2")" ]
}
publish() {
  local domain
  SERIAL=$((SERIAL + 1))
  for domain in alpha.test beta.test; do
    zone "$domain" >"/etc/bind/db.$domain"
    run_fact named-checkzone "$domain" "/etc/bind/db.$domain"
  done
  run_fact systemctl restart named.service
  eventually 30 record_is_out "$1" "$2"
}
names() {
  local domain
  for domain in alpha.test beta.test; do
    printf 'zone "%s" { type master; file "/etc/bind/db.%s"; };\n' "$domain" "$domain" \
      >>/etc/bind/named.conf.local
  done
  make_key alpha.test one
  make_key alpha.test two
  make_key beta.test one
  publish beta.test one
  rm -f /etc/resolv.conf
  printf 'nameserver 127.0.0.1\n' >/etc/resolv.conf
}

table() {
  printf '%s\n' "$@" | sed '/^$/d' >work/signers
  log "the table: $(tr '\n' ';' <work/signers)"
  install -o root -g "$FILTER" -m 0640 work/signers "$TABLE.new"
  mv -f "$TABLE.new" "$TABLE"
}
rows_but_alpha() {
  printf '%s\n' "$(id -u site-b):beta.test one" "0:alpha.test one" "0:beta.test one"
}

letter() {
  NUMBER=$((NUMBER + 1))
  SUBJECT="stand letter $NUMBER"
  { cat; printf 'To: %s\nSubject: %s\n\n%s\n' "$1" "$SUBJECT" "${BODY:-The body of letter $NUMBER.}"; } \
    >work/letter
  STARTED=$SECONDS
  LETTER=
}
mail_from() {
  local user=$1 to=$2
  letter "$to"
  log "+ sendmail as $user: $(tr '\n' '|' <work/letter)"
  runuser -u "$user" -- /usr/sbin/sendmail -i "$to" <work/letter >>"$STAND_LOG" 2>&1
}
smtp_from() {
  local user=$1 from=$2 to=$3
  letter "$to"
  log "+ SMTP as $user: $(tr '\n' '|' <work/letter)"
  runuser -u "$user" -- python3 -I -c "$SUBMIT" "$from" "$to" <work/letter >>"$STAND_LOG" 2>&1
}

arrived() {
  LETTER=$(grep -rlxF "Subject: $SUBJECT" "$MAIL"/*/new 2>/dev/null | head -n 1)
  [ -n "$LETTER" ]
}
delivered() {
  local limit=$1 status=0
  eventually "$limit" arrived || status=1
  SPENT=$((SECONDS - STARTED))
  [ "$status" -ne 0 ] || cp "$LETTER" "out/logs/letter-$NUMBER.eml"
  return "$status"
}
headers() { sed '/^$/q' "$LETTER" | sed -e ':a' -e 'N' -e '$!ba' -e 's/\n[[:space:]]\+/ /g'; }
signatures() { headers | grep -i '^dkim-signature:' || true; }
is_unsigned() { [ -z "$(signatures)" ]; }
is_signed_by() {
  local line
  line=$(signatures)
  log "$line"
  [ -n "$line" ] && [ "$(wc -l <<<"$line")" -eq 1 ] \
    && grep -q "[; ]d=$1;" <<<"$line" && grep -q "[; ]s=$2;" <<<"$line"
}
verifies() { dkimverify <"$1" >>"$STAND_LOG" 2>&1; }

expect_signed() {
  local number=$1 what=$2 domain=$3 selector=$4 limit=${5:-$PROMPT}
  if ! delivered "$limit"; then
    fail "$number" "$what" "not delivered in $limit s"
  elif ! is_signed_by "$domain" "$selector"; then
    fail "$number" "$what" "delivered without one signature of $domain by $selector"
  elif ! verifies "$LETTER"; then
    fail "$number" "$what" "signed, and dkimverify refuses the signature"
  else
    ok "$number" "$what" "delivered in $SPENT s, the signature d=$domain s=$selector verifies"
  fi
}
expect_unsigned() {
  local number=$1 what=$2 limit=${3:-$PROMPT}
  if ! delivered "$limit"; then
    fail "$number" "$what" "not delivered in $limit s"
  elif ! is_unsigned; then
    fail "$number" "$what" "delivered with a signature"
  else
    ok "$number" "$what" "delivered in $SPENT s without a signature"
  fi
}

mail_of_a() { mail_from site-a box@beta.test <<<'From: Site A <web@alpha.test>' || true; }

becomes_signed_by() {
  mail_of_a
  delivered "$PROMPT" && is_signed_by alpha.test "$1" && verifies "$LETTER"
}
becomes_unsigned() {
  mail_of_a
  delivered "$PROMPT" && is_unsigned
}
takes_effect() {
  local number=$1 what=$2 since=$SECONDS
  shift 2
  if eventually 30 "$@" >>"$STAND_LOG" 2>&1; then
    ok "$number" "$what" "in effect after $((SECONDS - since)) s"
  else
    fail "$number" "$what" "not in effect after 30 s"
  fi
}

config_is_valid() {
  (cd / && runuser -u "$FILTER" -- rspamadm configtest -s -c "/etc/$FILTER/rspamd.conf")
}
stock_is_off() {
  [ "$(systemctl is-enabled rspamd.service)" = disabled ] \
    && [ "$(systemctl is-active rspamd.service)" = inactive ]
}

harmless_first() {
  verdict A1 "the configuration of the signer" "rspamadm configtest takes it" "it does not" \
    config_is_valid
  verdict A2 "the rspamd.service of the package" "disabled and stopped" "it is not" stock_is_off
  mail_of_a
  expect_unsigned A3 "the owner of alpha.test while there is no table"
  table "$(id -u site-a):alpha.test one" "$(rows_but_alpha)"
  takes_effect A4 "the first table, with the signer running" becomes_signed_by one
}

changed_copy_is_refused() {
  sed 's/^The body of/The changed body of/' "$LETTER" >work/changed
  ! cmp -s "$LETTER" work/changed && ! verifies work/changed
}

signed_mail() {
  mail_from site-a box@beta.test <<<'From: Site A <web@alpha.test>' || true
  expect_signed B1 "alpha.test by its owner to a mailbox of beta.test" alpha.test one
  verdict B1 "a copy of that letter with another body" "dkimverify refuses it" "it takes it" \
    changed_copy_is_refused
  mail_from site-b box@alpha.test <<<'From: web@beta.test' || true
  expect_signed B2 "beta.test by its owner to a mailbox of alpha.test" beta.test one
  mail_from root box@beta.test <<<'From: root@alpha.test' || true
  expect_signed B3 "alpha.test by uid 0" alpha.test one
  BODY=$GTUBE
  mail_from site-a box@beta.test <<<'From: web@alpha.test' || true
  BODY=
  expect_signed B4 "a letter with the test pattern of spam filters" alpha.test one
}

origins() { headers | grep -i '^x-keel-origin' | tr '\n' ' '; }
origin_is_not_taken() {
  [ "$(origins)" = "X-Keel-Origin: $(id -u site-b) " ]
}

unsigned_mail() {
  local owner
  owner=$(id -u site-a)
  mail_from site-b box@beta.test <<<'From: web@alpha.test' || true
  expect_unsigned C1 "alpha.test by the uid of another site"
  mail_from site-a box@beta.test <<<'From: web@gamma.test' || true
  expect_unsigned C2 "a domain nobody here owns"
  mail_from site-a box@beta.test <<<'From: web@shop.alpha.test' || true
  expect_unsigned C3 "a subdomain of alpha.test by the owner of alpha.test"
  mail_from site-a box@beta.test <<<$'From: web@alpha.test\nFrom: web@alpha.test' || true
  expect_unsigned C4 "two From headers"
  mail_from site-a box@beta.test <<<'From: web@alpha.test, other@alpha.test' || true
  expect_unsigned C5 "two addresses in one From"
  mail_from site-b box@beta.test <<<"X-Keel-Origin: $owner"$'\nFrom: web@alpha.test' || true
  expect_unsigned C6 "another site with an X-Keel-Origin of the owner"
  verdict C6 "the X-Keel-Origin of that letter" "the uid of the sender alone" \
    "the submitted one is there" origin_is_not_taken
  mail_from site-b box@beta.test <<EOF || true
Received: by mail.stand.test (Postfix, from userid $owner)
	id 0123456789; Tue, 29 Dec 2026 12:00:00 +0000 (UTC)
From: web@alpha.test
EOF
  expect_unsigned C7 "another site with a forged Received of the owner"
  smtp_from site-a web@alpha.test box@beta.test \
    <<<"X-Keel-Origin: $owner"$'\nFrom: web@alpha.test' || true
  expect_unsigned C8 "the owner over SMTP to 127.0.0.1:25, with an X-Keel-Origin"
  mail_from www-data box@beta.test <<<'From: web@alpha.test' || true
  expect_unsigned C9 "alpha.test by www-data"
}

stopped() {
  run_fact systemctl stop "$UNIT"
  mail_of_a
  expect_unsigned D1 "the signer is stopped" "$BOUND"
  run_fact systemctl start "$UNIT"
  mail_of_a
  expect_signed D1 "the first letter after a start of the signer" alpha.test one
}
hung() {
  local since
  run_fact systemctl kill --signal=STOP "$UNIT"
  mail_of_a
  expect_unsigned D2 "the signer hangs" "$BOUND"
  since=$SECONDS
  for _ in 1 2 3; do
    mail_of_a
  done
  if delivered $((3 * BOUND)); then
    note D2 "three letters in a row while it hangs" "the last is delivered in $((SECONDS - since)) s"
  else
    fail D2 "three letters in a row while it hangs" "not delivered in $((3 * BOUND)) s"
  fi
  run_fact systemctl kill --signal=CONT "$UNIT"
  takes_effect D2 "the signer that hangs no more" becomes_signed_by one
}
no_socket() {
  rm -f "$SOCKET"
  mail_of_a
  expect_unsigned D3 "the socket of the running signer is missing" "$BOUND"
  run_fact systemctl restart "$UNIT"
  mail_of_a
  expect_signed D3 "the first letter after a restart of the signer" alpha.test one
}

processes() { sort -n "/sys/fs/cgroup/system.slice/$UNIT/cgroup.procs"; }
has_no_ports() {
  local pid found
  for pid in $(processes); do
    found=$(nsenter -t "$pid" -n ss -Hlntu) || return 1
    log "ports beside process $pid: ${found:-none}"
    [ -z "$found" ] || return 1
  done
  found=$(ss -Hlntup | grep rspamd || true)
  log "ports of rspamd on the server: ${found:-none}"
  [ -z "$found" ] && [ -n "$(processes)" ]
}
rights() { [ "$(stat -c '%U:%G %a' "$1")" = "$2" ]; }
reads_as() { runuser -u "$1" -- head -c 1 "$KEYS/alpha.test_one.key"; }
reads_table_as() { runuser -u "$1" -- head -c 1 "$TABLE"; }
connects_as() { runuser -u "$1" -- python3 -I -c "$CONNECT" "$SOCKET"; }
is_shut_to() {
  local user
  for user in "$@"; do
    log "+ the keys, the table and the socket as $user"
    ! reads_as "$user" && ! reads_table_as "$user" && ! connects_as "$user" || return 1
  done
}

shut_to_others() {
  verdict E1 "the ports of the signer" "no TCP and no UDP port" "there are some" has_no_ports
  verdict E2 "the socket" "$FILTER:postfix 0660" "other rights" rights "$SOCKET" "$FILTER:postfix 660"
  verdict E2 "a key" "root:$FILTER 0640" "other rights" \
    rights "$KEYS/alpha.test_one.key" "root:$FILTER 640"
  verdict E3 "postfix on the socket" "it connects" "it does not" connects_as postfix
  verdict E3 "the signer on a key" "it reads it" "it does not" reads_as "$FILTER"
  verdict E4 "a site on the keys, the table and the socket" "refused" "let in" is_shut_to site-a www-data
  verdict E5 "keel on the keys, the table and the socket" "refused" "let in" is_shut_to keel
}

is_the_same_process() { [ "$(processes)" = "$PROCESSES" ]; }

changes() {
  local owner
  owner=$(id -u site-a)
  PROCESSES=$(processes)
  table "$owner:alpha.test two" "$(rows_but_alpha)"
  takes_effect F1 "another selector in the table" becomes_signed_by two
  make_key alpha.test two
  publish alpha.test two
  mail_of_a
  expect_signed F2 "another key in the same file" alpha.test two
  table "$(rows_but_alpha)"
  takes_effect F3 "a row taken out of the table" becomes_unsigned
  table "$owner:alpha.test one" "$(rows_but_alpha)"
  takes_effect F4 "the row back in the table" becomes_signed_by one
  table ''
  takes_effect F5 "an empty table" becomes_unsigned
  verdict F6 "the processes of the signer after these changes" "the same" "others" is_the_same_process
}

memory() {
  local pid all=0 rss pss said=
  for pid in $(processes); do
    rss=$(awk '/^Rss:/ { print $2 }' "/proc/$pid/smaps_rollup")
    pss=$(awk '/^Pss:/ { print $2 }' "/proc/$pid/smaps_rollup")
    all=$((all + pss))
    said="$said$(tr '\0' ' ' <"/proc/$pid/cmdline" | cut -c1-40 | sed 's/ *$//') $((rss / 1024)) MiB, "
  done
  note G1 "the first start of the signer" "ready to sign in $STARTED_IN ms"
  note G2 "the resident memory of the signer" \
    "${said}together $((all / 1024)) MiB with the shared pages counted once"
}

scenario() {
  harmless_first
  signed_mail
  unsigned_mail
  shut_to_others
  stopped
  hung
  no_socket
  changes
  memory
}

keep_journal() {
  journalctl --no-pager -b >out/logs/journal.log 2>&1 || true
  cp /etc/postfix/main.cf /etc/postfix/master.cf out/logs/ 2>/dev/null || true
}
trap keep_journal EXIT

programs
people
names
mailboxes
signer
local_mail
scenario | tee -a out/results.txt
