#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: guesses-server.sh

Runs as root inside the throwaway Debian 13 machine. guesses.sh puts beside it lib.sh, guess.py and
bin/ with the keel binary of this tree and the directory deploy.

install.sh installs keel with the product panel, which brings postfix, dovecot and vsftpd with the
settings of keel, and apt-get brings fail2ban of Debian. Each jail of it gets one action file, which
writes down what it is called with. Every guesser has an address of its own.

A guesser takes a new password each time and goes on until the action file is called for its address or
90 s are over, so a row tells how many guesses were answered with a refusal by then.

A row with the status note is an experiment: what fail2ban would see with another filter or another
setting of the service. It fails nothing.
EOF
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/stand.log
# shellcheck source=hack/containers-stand/lib.sh
. ./lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
RULES=/etc/fail2ban
CALLED=$PWD/called.log
LINES=out/logs/lines.txt
FTP_CONF=/etc/vsftpd.conf
FTP_LOG=/var/log/vsftpd.log
NET4=10.77.0
NET6=fd77::
TIMES=5
PATIENCE=90
GUESSES=0
SPENT=0
MAILBOX=box@alpha.test
FTP_LOGIN=
SINCE=$(date +%s)

packages() {
  cloud-init status --wait >/dev/null || true
  apt-get -o DPkg::Lock::Timeout=300 update -q
  apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends jq curl fail2ban
}
keel_with_panel() {
  bash bin/deploy/install.sh --product panel --binary "$PWD/bin/keel" --listen 127.0.0.1:1500 --yes
}

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json) 2>>"$STAND_LOG"; }
made() {
  local answer
  answer=$(ctl "$@") || true
  log "keel ctl $1: $answer"
  jq -er '.data.id' <<<"$answer"
}
has_logins() {
  grep -q "^$MAILBOX:" /etc/dovecot/keel/keel-panel-passwd && [ -s /etc/vsftpd/keel/keel-panel-passwd ]
}
logins() {
  local account user site domain password
  password=$(openssl rand -hex 16)
  account=$(made keel.account.create kind=user) || return 1
  user=$(made hosting.user.create name=site-a "account=$account") || return 1
  eventually 60 getent passwd site-a || return 1
  sleep 5
  site=$(made hosting.site.create "user=$user" domain=alpha.test) || return 1
  domain=$(made hosting.mail.domain.create name=alpha.test "account=$account") || return 1
  made hosting.mail.mailbox.create "domain=$domain" local=box "password=$password" quota=64 || return 1
  made hosting.ftp.create "site=$site" name=files "password=$password" || return 1
  eventually 90 has_logins || return 1
  FTP_LOGIN=$(cut -d: -f1 /etc/vsftpd/keel/keel-panel-passwd | head -n 1)
  useradd --create-home --shell /bin/bash person
  printf 'person:%s\n' "$password" | chpasswd
}

takes_passwords() {
  grep -rl '^PasswordAuthentication no' /etc/ssh/sshd_config /etc/ssh/sshd_config.d \
    | xargs -r sed -i '/^PasswordAuthentication no/d'
  systemctl reload ssh.service
  sshd -T | grep -x 'passwordauthentication yes'
}

guessers() {
  local number
  ip netns add guesser
  ip link add guess0 type veth peer name wire0 netns guesser
  ip addr add "$NET4.1/24" dev guess0
  ip -6 addr add "${NET6}1/64" dev guess0 nodad
  ip link set guess0 up
  ip -n guesser link set lo up
  ip -n guesser link set wire0 up
  for number in $(seq 11 69); do
    ip -n guesser addr add "$NET4.$number/24" dev wire0
    ip -n guesser -6 addr add "$NET6$number/64" dev wire0 nodad
  done
}

jails() {
  cat >called <<EOF
#!/bin/sh
printf '%s\n' "\$*" >>$CALLED
EOF
  chmod +x called
  : >"$CALLED"
  cat >"$RULES/action.d/keel-stand.conf" <<EOF
[Definition]
actionban = $PWD/called block <name> <ip> <failures>
actionunban = $PWD/called unblock <name> <ip>

[Init]
name = default
EOF
  cat >"$RULES/filter.d/stand-dovecot.conf" <<'EOF'
[INCLUDES]
before = common.conf

[Definition]
_daemon = dovecot
failregex = ^%(__prefix_line)s(?:imap|pop3|managesieve|submission)-login: Login aborted: [^(]*\(auth failed, \d+ attempts(?: in \d+ secs)?\)(?: \(\w+\))?: (?:user=<.*>, )?(?:method=\S+, )?rip=<ADDR>, lip=\S+(?:, TLS)?(?:, session=<\S+>)?\s*$
journalmatch = _SYSTEMD_UNIT=dovecot.service
EOF
  cat >"$RULES/filter.d/stand-auth.conf" <<'EOF'
[INCLUDES]
before = common.conf

[Definition]
_daemon = dovecot
failregex = ^%(__prefix_line)sauth\(.*,<ADDR>,sasl:[\w-]+\)(?:<\S*>)?: [\w-]+: (?:[Uu]nknown user|[Pp]assword mismatch)\s*$
journalmatch = _SYSTEMD_UNIT=dovecot.service
EOF
  cat >"$RULES/filter.d/stand-vsftpd.conf" <<'EOF'
[INCLUDES]
before = common.conf

[Definition]
_daemon = vsftpd
failregex = ^(?:%(__prefix_line)s|\s*)(?:\[pid \d+\] )?\[.*\] FAIL LOGIN: Client "<ADDR>"\s*$
journalmatch = _SYSTEMD_UNIT=vsftpd.service
EOF
  cat >"$RULES/jail.d/keel-stand.conf" <<EOF
[DEFAULT]
usedns = no
maxretry = $TIMES
findtime = 10m
bantime = 1h
action = keel-stand[name=%(__name__)s]

[sshd]
enabled = true

[postfix-sasl]
enabled = true

[dovecot]
enabled = true

[vsftpd]
enabled = true

[vsftpd-journal]
enabled = true
filter = vsftpd
backend = systemd
journalmatch = _SYSTEMD_UNIT=vsftpd.service

[stand-dovecot]
enabled = true
backend = systemd

[stand-auth]
enabled = true
backend = systemd

[stand-vsftpd]
enabled = true
logpath = $FTP_LOG

[stand-vsftpd-journal]
enabled = true
filter = stand-vsftpd
backend = systemd
EOF
  touch "$FTP_LOG"
  fail2ban-client -t
  systemctl restart fail2ban.service
  eventually 30 fail2ban-client status stand-vsftpd-journal
  fail2ban-client -d >out/logs/fail2ban-settings.txt
  fail2ban-client status
}

lines_of() {
  {
    journalctl --no-pager -o short-iso --since "@$SINCE"
    sed 's/^/vsftpd.log: /' "$FTP_LOG"
  } | grep -F -- "$1" | grep -vE ' (sudo|fail2ban[^ ]*|systemd)\[' || true
}
tells_lines() {
  printf '== %s, %s\n' "$1" "$2" >>"$LINES"
  lines_of "$2" >>"$LINES"
  lines_of "$2" | tail -n "${3:-4}" | sed 's/^/      /'
}

called_for() { grep -qxE "block $1 ${2//./\\.} [1-9][0-9]*" "$CALLED"; }
called_twice_for() { [ "$(grep -cxE "block $1 ${2//./\\.} [1-9][0-9]*" "$CALLED")" = 2 ]; }
server_for() { case $1 in *:*) printf '%s1' "$NET6" ;; *) printf '%s.1' "$NET4" ;; esac; }
guesses_until() {
  local way=$1 source=$2 login=$3 began=$SECONDS pid status=0
  shift 3
  ip netns exec guesser python3 -I guess.py "$way" "$source" "$(server_for "$source")" "$login" "$PATIENCE" \
    >guesses.out 2>&1 &
  pid=$!
  eventually "$PATIENCE" "$@" || status=1
  SPENT=$((SECONDS - began))
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  GUESSES=$(grep -c ' said: ' guesses.out || true)
  log "+ guesses over $way from $source as $login until $*"
  cat guesses.out >>"$STAND_LOG"
  return "$status"
}

expect_seen() {
  local number=$1 what=$2 jail=$3 way=$4 source=$5 login=$6
  if guesses_until "$way" "$source" "$login" called_for "$jail" "$source"; then
    ok "$number" "$what" "$jail calls the action after $GUESSES refused guesses in $SPENT s"
  else
    fail "$number" "$what" "$jail never calls the action: $GUESSES refused guesses in $SPENT s"
  fi
  tells_lines "$what" "$source"
}
would_see() {
  local number=$1 what=$2 jail=$3 way=$4 source=$5 login=$6
  if guesses_until "$way" "$source" "$login" called_for "$jail" "$source"; then
    note "$number" "$what" "$jail calls the action after $GUESSES refused guesses in $SPENT s"
  else
    note "$number" "$what" "$jail does not either: $GUESSES refused guesses in $SPENT s"
  fi
  tells_lines "$what" "$source"
}

blamed() { grep -qF " $1 " "$CALLED"; }
blames() {
  local number=$1 what=$2 way=$3 source=$4 victim=$5 login=$6 said
  PATIENCE=45 guesses_until "$way" "$source" "$login" blamed "$victim" || true
  said=$(grep -F " $victim " "$CALLED" || true)
  if [ -z "$said" ]; then
    ok "$number" "$what" "nobody else is blamed after $GUESSES guesses"
  else
    fail "$number" "$what" "somebody else is blamed: ${said//$'\n'/, }"
  fi
  said=$(grep -F " $source " "$CALLED" || true)
  note "$number" "$what, the guesser" "${said:+blamed: }${said//$'\n'/, }${said:-not blamed}"
  tells_lines "$what" "$victim"
}

unblocks() {
  fail2ban-client set sshd unbanip "$NET4.11" \
    && eventually 10 grep -qxF "unblock sshd $NET4.11" "$CALLED"
}
unblocks_network() {
  fail2ban-client set sshd unbanip "$NET6/64" \
    && eventually 10 grep -qxF "unblock sshd ${NET6}12" "$CALLED" \
    && eventually 10 grep -qxF "unblock sshd ${NET6}14" "$CALLED"
}

ftp_with() {
  printf '%s\n' "$@" >"$FTP_CONF"
  systemctl restart vsftpd.service
  eventually 10 systemctl is-active --quiet vsftpd.service
}

collect() {
  cp "$CALLED" out/logs/called.log
  cp /var/log/fail2ban.log "$FTP_LOG" out/logs/
  journalctl --no-pager -o short-iso --since "@$SINCE" -u ssh.service -u postfix.service \
    -u dovecot.service -u vsftpd.service -u fail2ban.service >out/logs/services.log
  dpkg-query -W -f '${Package} ${Version}\n' fail2ban openssh-server postfix dovecot-core vsftpd \
    libpam-pwdfile >out/logs/versions.txt
  cp "$FTP_CONF" out/logs/vsftpd.conf
  doveconf -n >out/logs/doveconf.txt
  systemctl list-units --type=service --no-pager >out/logs/units.txt
}
trap 'collect >>"$STAND_LOG" 2>&1 || true' EXIT

start() {
  local number=$1 what=$2 hold=$3
  shift 3
  verdict "$number" "$what" "$hold" "it does not; see stand.log" "$@"
}

{
  echo "--- setting up"
  packages >>"$STAND_LOG" 2>&1
  start S1 "install.sh with the product panel" "it ends well" keel_with_panel
  start S2 "a mailbox, an FTP login and a person of the system" "made" logins
  start S3 "sshd with the settings of Debian" "takes passwords" takes_passwords
  guessers >>"$STAND_LOG" 2>&1
  start S4 "fail2ban of Debian with the action file of the stand" "runs all its jails" jails

  cp "$FTP_CONF" ftp-of-keel
  mapfile -t OF_KEEL <ftp-of-keel

  expect_seen D1 "sshd, root, IPv4" sshd ssh "$NET4.11" root
  expect_seen D1 "sshd, a person of the system, IPv6" sshd ssh "${NET6}12" person
  expect_seen D1 "sshd, a name nobody has, IPv4" sshd ssh "$NET4.13" nobody-here
  expect_seen D1 "sshd, a name nobody has, IPv6" sshd ssh "${NET6}14" nobody-here
  start D1 "fail2ban takes a block back" "the action is called to unblock" unblocks
  start D1 "fail2ban takes back every block of a /64" "the action is called for each address" \
    unblocks_network
  start D1 "the same guesser after that" "the action is called to block again" \
    guesses_until ssh "$NET4.11" root called_twice_for sshd "$NET4.11"

  expect_seen D2 "postfix on 465, a mailbox, IPv4" postfix-sasl smtps "$NET4.21" "$MAILBOX"
  expect_seen D2 "postfix on 587, a mailbox, IPv6" postfix-sasl submission "${NET6}22" "$MAILBOX"
  expect_seen D2 "postfix on 465, a name nobody has, IPv6" postfix-sasl smtps "${NET6}23" nobody@alpha.test

  expect_seen D3 "dovecot on 993, a mailbox, IPv4" dovecot imaps "$NET4.31" "$MAILBOX"
  expect_seen D3 "dovecot on 993, a mailbox, IPv6" dovecot imaps "${NET6}32" "$MAILBOX"
  would_see D3 "a filter for the end of a connection to dovecot 2.4, IPv4" \
    stand-dovecot imaps "$NET4.33" "$MAILBOX"
  would_see D3 "a filter for the end of a connection to dovecot 2.4, IPv6" \
    stand-dovecot imaps "${NET6}34" nobody@alpha.test
  would_see D3 "the same filter and one connection held open" \
    stand-dovecot imaps-held "$NET4.35" "$MAILBOX"

  expect_seen D4 "vsftpd as keel sets it up, a login of the panel" vsftpd ftp "$NET4.41" "$FTP_LOGIN"
  would_see D4 "the same in the journal" vsftpd-journal ftp "$NET4.42" "$FTP_LOGIN"

  ftp_with "${OF_KEEL[@]}" xferlog_enable=YES
  would_see D5 "vsftpd of keel with xferlog_enable, a filter of its own" \
    stand-vsftpd ftp "$NET4.43" "$FTP_LOGIN"
  blames D5 "vsftpd with xferlog_enable, a login name that carries an address" ftp "$NET4.44" 203.0.113.44 \
    'x] FAIL LOGIN: Client "203.0.113.44", [x'
  ftp_with "${OF_KEEL[@]}" xferlog_enable=YES syslog_enable=YES
  would_see D5 "vsftpd of keel with xferlog_enable and syslog_enable, a filter of its own" \
    stand-vsftpd-journal ftp "$NET4.45" "$FTP_LOGIN"
  blames D5 "vsftpd with syslog_enable, a login name that carries an address" ftp "$NET4.46" 203.0.113.46 \
    'x] FAIL LOGIN: Client "203.0.113.46"'

  cp "$FTP_CONF.orig" "$FTP_CONF"
  systemctl restart vsftpd.service
  eventually 10 systemctl is-active --quiet vsftpd.service
  expect_seen D6 "vsftpd as Debian sets it up, a person of the system, IPv4" vsftpd ftp "$NET4.47" person
  expect_seen D6 "vsftpd as Debian sets it up, a name nobody has, IPv6" vsftpd ftp "${NET6}48" nobody-here
  ftp_with "${OF_KEEL[@]}"

  blames D7 "sshd, a login name that carries an address" ssh "$NET4.51" 203.0.113.51 \
    'x from 203.0.113.51 port 22 ssh2'
  blames D7 "postfix, a login name that carries an address" smtps "$NET4.52" 203.0.113.52 \
    'x unknown[203.0.113.52]: SASL PLAIN authentication failed: x'
  blames D7 "dovecot, a login name that carries an address" imaps "$NET4.53" 203.0.113.53 \
    'x>, method=PLAIN, rip=203.0.113.53, lip=10.77.0.1, TLS, session=<x'

  printf 'auth_verbose = yes\n' >/etc/dovecot/conf.d/99-stand.conf
  systemctl restart dovecot.service
  would_see D8 "auth_verbose of dovecot and a filter for it, 993" stand-auth imaps "$NET4.61" "$MAILBOX"
  would_see D8 "the same, one connection to 993 held open" stand-auth imaps-held "${NET6}62" "$MAILBOX"
  would_see D8 "the same, 465" stand-auth smtps "$NET4.63" "$MAILBOX"
  would_see D8 "the same, 587 and a name nobody has" stand-auth submission "${NET6}64" nobody@alpha.test
  blames D8 "auth_verbose, a login name that carries an address, 993" imaps "$NET4.65" 203.0.113.65 \
    'x,203.0.113.65,sasl:plain): passwd-file: Password mismatch'
  blames D8 "auth_verbose, a login name that carries an address, 465" smtps "$NET4.66" 203.0.113.66 \
    'x,203.0.113.66,sasl:plain)<x>: passwd-file: unknown user'
} 2>&1 | tee out/transcript.txt
grep -E '^(ok|FAIL|note) ' out/transcript.txt >out/results.txt
collect >>"$STAND_LOG" 2>&1 || true
cat out/logs/versions.txt
