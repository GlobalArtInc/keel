# shellcheck shell=bash
# shellcheck disable=SC2034
mkdir -p out/logs work
export STAND_LOG=$PWD/out/logs/mail.log
# shellcheck source=hack/containers-stand/lib.sh
. ./lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
POLICY=/etc/keel/agent.yaml
SEAL=/etc/keel/mail-keys.key
MASTER_CF=/etc/postfix/master.cf
MAIN_CF=/etc/postfix/main.cf
FILTER=keel-mail-filter
UNIT=$FILTER.service
SOCKET=/run/$FILTER/milter.sock
KEYS=/var/lib/keel-panel-dkim
TABLE=$KEYS/signers
READY=/etc/$FILTER/ready
OWN_MARK=/etc/$FILTER/own-filter
MAIL=/var/lib/keel-panel-mail
PROMPT=15
BOUND=45
FOREIGN_MILTER='{ inet:127.0.0.1:11999, connect_timeout=2s, default_action=accept }'
OWN_FILTER='goes through a filter of its own already'
OWN_FACT='Mail goes through a filter of the server, the panel does not sign it'
SKIPS_RULES='postfix skips the rules that tell the signer who has sent a letter'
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
ANSWER=
PRODUCTS=panel
declare -A ACCOUNTS ZONES USERS DOMAINS

must() {
  local number=$1 what=$2 hold=$3 broke=$4
  shift 4
  if "$@" >>"$STAND_LOG" 2>&1; then
    ok "$number" "$what" "$hold"
  else
    fail "$number" "$what" "$broke"
    return 1
  fi
}

host_name() {
  cloud-init status --wait >>"$STAND_LOG" 2>&1 || true
  hostnamectl set-hostname mail.stand.test
  printf '127.0.1.1 mail.stand.test mail\n' >>/etc/hosts
  run_fact apt-get -o DPkg::Lock::Timeout=300 update -q
  run_fact apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends jq curl
}

install_keel() {
  local script=$1
  shift
  log "+ $script $*"
  bash "$script" --product "$PRODUCTS" --listen 127.0.0.1:1500 --yes "$@" 2>&1 \
    | tee -a "$STAND_LOG" >work/install.log
}

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json) 2>>"$STAND_LOG"; }
panel_answers() { ctl keel.component.list | jq -e 'has("data")'; }
made() {
  local answer
  answer=$(ctl "$@") || true
  log "keel ctl $1: $answer"
  jq -er '.data.id' <<<"$answer"
}
ask() {
  ANSWER=$(python3 -I ask-agent.py "$1" "$2" 2>>"$STAND_LOG") || return 1
  log "$1 $2: $ANSWER"
}
refused_as() { jq -e --arg key "$1" '.ok == false and .error.key == $key' <<<"$ANSWER"; }
state_is() { ask hosting.mail.sign.state '{}' && jq -e ".ok and (.data | $1)" <<<"$ANSWER"; }
has_box() {
  postmap -q "box@$1" hash:/etc/postfix/keel/keel-panel-mailboxes \
    && grep -q "^box@$1:" /etc/dovecot/keel/keel-panel-passwd
}
mailboxes() {
  local account domain id password
  password=$(openssl rand -hex 16)
  account=$(made keel.account.create kind=user) || return 1
  for domain in alpha.test beta.test; do
    id=$(made hosting.mail.domain.create "name=$domain" "account=$account") || return 1
    made hosting.mail.mailbox.create "domain=$id" local=box "password=$password" quota=64 || return 1
  done
  eventually 60 has_box alpha.test && eventually 60 has_box beta.test
}

owner() {
  local user=$1 domain=$2
  ACCOUNTS[$domain]=$(made keel.account.create kind=user) || return 1
  ZONES[$domain]=$(made dns.zone.create "name=$domain" "account=${ACCOUNTS[$domain]}") || return 1
  USERS[$domain]=$(made hosting.user.create "name=$user" "account=${ACCOUNTS[$domain]}") || return 1
  DOMAINS[$domain]=$(made hosting.mail.domain.create "name=$domain" "account=${ACCOUNTS[$domain]}") \
    || return 1
  made hosting.mail.mailbox.create "domain=${DOMAINS[$domain]}" local=box \
    "password=$(openssl rand -hex 16)" quota=64 || return 1
  eventually 60 has_box "$domain" && eventually 60 getent passwd "$user"
}
owners() { owner site-a alpha.test && owner site-b beta.test; }
selector_of() {
  ctl hosting.mail.key.get "id=${DOMAINS[$1]}" | jq -er '.data.keys[0].selector'
}
no_problem_is_left() {
  ctl notify.problem.list | jq -e \
    '[.data.data[] | select((.key | startswith("hosting.mail.")) and .clearedAt == null)] == []'
}
in_the_table() {
  local selector
  selector=$(selector_of "$2") && grep -qxF "$(id -u "$1"):$2 $selector" "$TABLE" 2>/dev/null
}
are_both_in_the_table() { in_the_table site-a alpha.test && in_the_table site-b beta.test; }

asks_bind() {
  local known=/run/systemd/resolve/resolv.conf forwarder
  run_fact apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends \
    bind9-dnsutils python3-dkim openssl || return 1
  [ -f "$known" ] || known=/etc/resolv.conf
  forwarder=$(awk '$1 == "nameserver" { print $2; exit }' "$known")
  cat >/etc/bind/named.conf.options <<EOF
options {
  directory "/var/cache/bind";
  forward only;
  forwarders { $forwarder; };
  dnssec-validation no;
  listen-on { 127.0.0.1; };
  listen-on-v6 { none; };
};
EOF
  run_fact systemctl restart named.service || return 1
  rm -f /etc/resolv.conf
  printf 'nameserver 127.0.0.1\n' >/etc/resolv.conf
  run_fact systemctl restart postfix.service && getent hosts deb.debian.org
}

people() {
  local name
  for name in site-a site-b; do
    useradd --create-home --shell /bin/bash "$name"
  done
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
  run_fact apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends \
    bind9 bind9-dnsutils python3-dkim openssl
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
  run_fact systemctl restart postfix.service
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
  LETTER=$(grep -rlxF "Subject: $SUBJECT" "$MAIL"/*/Maildir/new 2>/dev/null | head -n 1)
  [ -n "$LETTER" ]
}
delivered() {
  local limit=$1 status=0
  eventually "$limit" arrived || status=1
  SPENT=$((SECONDS - STARTED))
  [ "$status" -ne 0 ] || cp "$LETTER" "out/logs/letter-$NUMBER.eml"
  return "$status"
}
is_put_off() { postqueue -j | jq -e 'select(.queue_name == "deferred")'; }
dovecot_reloads() {
  journalctl --sync
  journalctl -q --no-pager -o cat -u dovecot.service | grep -cF 'SIGHUP received' || true
}
has_reloaded_since() { [ "$(dovecot_reloads)" -gt "$1" ]; }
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

is_masked() {
  [ "$(systemctl is-enabled rspamd.service)" = masked ] \
    && [ "$(systemctl is-active rspamd.service)" = inactive ]
}
never_ran() {
  local said
  said=$(journalctl --no-pager -b -o cat -u rspamd.service)
  log "the journal of rspamd.service: ${said:-empty}"
  ! grep -qi 'start' <<<"$said" && ! ss -Hlntu | grep -E ':1133[2-4]\b'
}
stock_is_off() { is_masked && never_ran; }
is_running() { systemctl is-active --quiet "$1" && systemctl is-enabled --quiet "$1"; }

processes() { sort -n "/sys/fs/cgroup/system.slice/$UNIT/cgroup.procs"; }
rights() { [ "$(stat -c '%U:%G %a' "$1")" = "$2" ]; }
is_shut_file() { ! runuser -u "$1" -- head -c 1 "$2"; }

without_sending() {
  awk '/^[^ #]/ { skips = 0 }
    /^keel-submit-cleanup unix / {
      if (held != "") print held
      held = ""
      skips = 1
      next
    }
    /^((submissions|submission) inet|keel-webmail unix) / {
      if (held != "") print held
      held = $0
      next
    }
    held != "" { skips = /syslog_name=postfix\/keel-/; if (!skips) print held; held = "" }
    !skips
    END { if (held != "") print held }' "$1"
}
snapshot() {
  local file unit
  for file in "$MAIN_CF" "$MASTER_CF" "$POLICY" "$POLICY.before-mail" "$SEAL" \
    /etc/dovecot/conf.d/90-keel-panel.conf /etc/ssl/keel/keel-panel-mail.pem \
    /etc/postfix/keel /etc/postfix/keel/* "/etc/$FILTER" "/etc/$FILTER"/* \
    "/etc/systemd/system/$UNIT" "$KEYS" "/var/lib/$FILTER" \
    /etc/dovecot/conf.d/91-keel-panel-webmail.conf /etc/keel-webmail /etc/keel-webmail/* \
    /etc/tmpfiles.d/keel-webmail.conf /etc/systemd/system/keel-webmail.service \
    /etc/systemd/system/keel-webmail-submit.socket /etc/systemd/system/keel-webmail-submit.service; do
    if [ -f "$file" ]; then
      printf '%s %s\n' "$(stat -c '%n %U:%G %a %i' "$file")" "$(sha256sum <"$file")"
    elif [ -e "$file" ]; then
      stat -c '%n %U:%G %a %i' "$file"
    fi
  done
  for unit in postfix.service dovecot.service keel.service keel-privileged.service "$UNIT" \
    keel-webmail.service; do
    systemctl show --property Id,MainPID,NRestarts,ExecMainStartTimestampMonotonic "$unit"
  done
  systemctl show --property Id,ActiveState,ActiveEnterTimestampMonotonic keel-webmail-submit.socket
  systemctl is-enabled rspamd.service keel-webmail-submit.socket || true
  dpkg-query -W -f '${Package} ${db:Status-Status} ${Version}\n' | sort
}
is_as_it_was() { diff out/before <(snapshot); }
set_up() {
  local status=0
  "$KEEL" panel setup mail >work/setup.log 2>&1 </dev/null || status=$?
  sed -e 's/^/setup: /' work/setup.log >>"$STAND_LOG"
  return "$status"
}
changes_nothing() {
  snapshot >out/before
  set_up && grep -qxF 'nothing to change' work/setup.log && is_as_it_was
}
changes_nothing_beside() { changes_nothing && grep -qF "$OWN_FILTER" work/setup.log; }
refuses_over() {
  snapshot >out/before
  ! set_up && grep -qF "$1" work/setup.log && is_as_it_was
}

row_is() {
  local row
  row=$(ctl keel.component.list | jq -c '.data.data[] | select(.id == "hosting.mail")') || return 1
  log "keel.component.list: $row"
  jq -e "$1" <<<"$row"
}
is_unfinished() { row_is '.state == "unfinished" and .installs'; }
is_on() { row_is '.state == "on" and .installs != true and .stateText == null'; }
says_own_filter() { row_is ".facts | contains(\"$OWN_FACT\")"; }
shows_on() { is_on && ! says_own_filter; }
shows_own_filter() { is_on && says_own_filter; }

keep_journal() {
  journalctl --no-pager -b >out/logs/journal.log 2>&1 || true
  cp "$MAIN_CF" "$MASTER_CF" "$POLICY" out/logs/ 2>/dev/null || true
}
trap keep_journal EXIT
