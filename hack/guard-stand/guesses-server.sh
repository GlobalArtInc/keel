#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: guesses-server.sh before | after

Runs as root inside the throwaway Debian 13 machine. guesses.sh puts beside it lib.sh, guess.py, ask.py
and bin/ with the keel binary of this tree and the directory deploy, and reboots the machine between the
two parts.

before: install.sh installs keel with the product panel, which brings postfix, dovecot and vsftpd with the
settings of keel; apt-get brings fail2ban of Debian. The agent is asked over its socket, as the panel asks
it, to turn the protection on. Every guesser has an address of its own in another network namespace, and
over IPv6 a /64 of its own. It takes a new password each time until its address is blocked or 90 s are
over, so a row tells how many guesses were answered with a refusal by then.

after: the blocks and the allowlist after the reboot, a stopped fail2ban, settings of root, turning off and
uninstall.sh.
EOF
}

case "${1:-}" in
  before | after) PART=$1 ;;
  -h | --help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/stand-$PART.log
# shellcheck source=hack/containers-stand/lib.sh
. ./lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
RULES=/etc/fail2ban
OURS=(jail.d/keel-guard.conf action.d/keel-guard.conf filter.d/keel-guard-mail.conf filter.d/keel-guard-ftp.conf)
STATE=/var/lib/keel-guard-blocks
TABLE=keel_guard_blocks
LINES=out/logs/lines.txt
DROP_IN=/etc/dovecot/conf.d/90-keel-panel.conf
FTP_CONF=/etc/vsftpd.conf
NET4=10.77.0
NET6=fd77:0:0
FRIEND=$NET4.19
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
  apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends \
    jq curl netcat-openbsd fail2ban python3-systemd
  systemctl disable --now fail2ban.service
}
keel_with_panel() {
  bash bin/deploy/install.sh --product panel --binary "$PWD/bin/keel" --listen 127.0.0.1:1500 --yes \
    && "$KEEL" guard setup </dev/null && eventually 60 test -S /run/keel/agent.sock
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
  ip -6 addr add "$NET6::1/64" dev guess0 nodad
  ip link set guess0 up
  ip -n guesser link set lo up
  ip -n guesser link set wire0 up
  ip -n guesser -6 addr add "$NET6::2/64" dev wire0 nodad
  ip -6 route add "$NET6::/48" via "$NET6::2"
  for number in $(seq 11 69); do
    ip -n guesser addr add "$NET4.$number/24" dev wire0
    ip -n guesser -6 addr add "$NET6:$number::1/128" dev wire0 nodad
    ip -n guesser -6 addr add "$NET6:$number::2/128" dev wire0 nodad
  done
}

ask() {
  local answer
  answer=$(runuser -u keel -- python3 -I - "$@" <ask.py 2>>"$STAND_LOG") || true
  log "$*: $answer"
  printf '%s\n' "$answer"
}
did() { [ "$(ask "$@" | jq -r .ok)" = true ]; }
refused_as() {
  local key=$1
  shift
  ask "$@" | grep -F "\"$key\""
}
looks() { ask guard.blocks.look '{}' | jq -e ".data | $1"; }
turns_on() { did guard.blocks.on "{\"allow\":[\"$FRIEND\"]}"; }

shown() { case $1 in *:*) printf '%s::/64' "${1%::*}" ;; *) printf '%s' "$1" ;; esac; }
blocked() { "$KEEL" guard blocks | grep -F "$1 $(shown "$2") "; }
is_not_blocked() { ! blocked "$@"; }
server_for() { case $1 in *:*) printf '%s::1' "$NET6" ;; *) printf '%s.1' "$NET4" ;; esac; }
reaches() { ip netns exec guesser nc -z -w 3 -s "$1" "$(server_for "$1")" "$2"; }
is_cut() { ! reaches "$@"; }
is_cut_from() {
  local source=$1 port
  shift
  for port in "$@"; do
    is_cut "$source" "$port" || return 1
  done
}
reaches_all() {
  local source=$1 port
  shift
  for port in "$@"; do
    reaches "$source" "$port" || return 1
  done
}

tells_lines() {
  journalctl --sync
  {
    printf '== %s, %s\n' "$1" "$2"
    journalctl --no-pager -o short-iso --since "@$SINCE" | grep -F -- "$2" \
      | grep -vE ' (sudo|fail2ban[^ ]*|systemd)\[' || true
  } >>"$LINES"
}
guesses_until() {
  local way=$1 source=$2 login=$3 began=$SECONDS pid status=0
  shift 3
  ip netns exec guesser python3 -I guess.py "$way" "$source" "$(server_for "$source")" "$login" "$PATIENCE" \
    >guesses.out 2>&1 &
  pid=$!
  eventually "$PATIENCE" "$@" >>"$STAND_LOG" || status=1
  SPENT=$((SECONDS - began))
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  GUESSES=$(grep -c ' said: ' guesses.out || true)
  log "+ guesses over $way from $source as ${login:0:80} until $*"
  cut -c1-300 guesses.out >>"$STAND_LOG"
  return "$status"
}
records_of() { grep -cF "Found $1 " /var/log/fail2ban.log || true; }

expect_blocked() {
  local number=$1 what=$2 service=$3 way=$4 source=$5 login=$6 said
  if ! guesses_until "$way" "$source" "$login" blocked "$service" "$source"; then
    fail "$number" "$what" "never blocked: $GUESSES refused guesses in $SPENT s"
  else
    said="blocked after $GUESSES refused guesses and $(records_of "$source") records in $SPENT s"
    if [ "$GUESSES" -lt "$TIMES" ]; then
      fail "$number" "$what" "too early: $said"
    else
      ok "$number" "$what" "$said"
    fi
  fi
  tells_lines "$what" "$source"
}

blames() {
  local number=$1 what=$2 way=$3 source=$4 victim=$5 login=$6 said
  PATIENCE=45 guesses_until "$way" "$source" "$login" blamed "$victim" || true
  said=$(blamed "$victim" || true)
  if [ -z "$said" ]; then
    ok "$number" "$what" "nobody else is blocked after $GUESSES guesses"
  else
    fail "$number" "$what" "somebody else is blocked: ${said//$'\n'/, }"
  fi
  tells_lines "$what" "$victim"
}
blamed() { "$KEEL" guard blocks | grep -F " $1 "; }

in_the_unit_of_sshd() {
  bash -c 'echo $$ >/sys/fs/cgroup/system.slice/ssh.service/cgroup.procs; exec "$@"' bash "$@"
}
writes() {
  local tag=$1 line=$2 number
  shift 2
  {
    for number in $(seq 25); do
      printf '%s\n' "$line"
    done
    sleep 2
  } | "$@" -t "$tag"
}
forged() {
  local refusal='Failed password for root from 203.0.113'
  local person=(runuser -u person --)
  install -m 0755 -o person /usr/bin/logger /home/person/sshd
  writes dovecot 'auth(x,203.0.113.70,sasl:plain)<x>: passwd-file: Password mismatch' "${person[@]}" logger
  writes vsftpd '[x] FAIL LOGIN: Client "203.0.113.71"' "${person[@]}" logger
  writes sshd-session "$refusal.72 port 22 ssh2" "${person[@]}" logger
  writes sshd-session "$refusal.73 port 22 ssh2" "${person[@]}" /home/person/sshd
  writes sshd-session "$refusal.74 port 22 ssh2" \
    in_the_unit_of_sshd setpriv --reuid person --clear-groups logger
  writes sshd-session "$refusal.75 port 22 ssh2" in_the_unit_of_sshd logger
  journalctl --sync
  [ "$(journalctl -q -o cat _SYSTEMD_UNIT=ssh.service "_UID=$(id -u person)" | grep -cF 203.0.113.74)" -ge 10 ]
}
nobody_is_blamed_for_forged_lines() {
  eventually 30 blamed 203.0.113.75 || return 1
  ! "$KEEL" guard blocks | grep -E ' 203\.0\.113\.7[0-4] '
}

from_the_server_itself() {
  local source
  for source in 127.0.0.1 "$NET4.1"; do
    python3 -I guess.py imaps "$source" "$source" "$MAILBOX" 60 >guesses.out 2>&1
    cat guesses.out
    [ "$(grep -c ' said: ' guesses.out)" -gt "$TIMES" ] || return 1
  done
  ! "$KEEL" guard blocks | grep -E " (127\.0\.0\.1|${NET4//./\\.}\.1) "
}
friend_guesses() {
  PATIENCE=45 guesses_until ssh "$FRIEND" nobody-here false
  [ "$GUESSES" -gt $((TIMES + 2)) ] && is_not_blocked ssh "$FRIEND" && reaches "$FRIEND" 22
}
root_blocks_nobody_of_ours() {
  "$KEEL" guard block ssh "$FRIEND" | grep -F 'allowlist' \
    && "$KEEL" guard block mail 127.0.0.1 | grep -F 'address of this server' \
    && "$KEEL" guard block mail "$NET4.1" | grep -F 'address of this server' \
    && "$KEEL" guard block mail "$NET6::1" | grep -F 'address of this server' \
    && ! "$KEEL" guard block ssh '203.0.113.9 accept' && ! "$KEEL" guard block telnet 203.0.113.9
}
without_a_count() {
  "$KEEL" guard block ssh 203.0.113.80 \
    && ask guard.blocks.list '{"search":"203.0.113.80","from":0,"size":5}' \
    | jq -e '.data.total == 1 and .data.rows[0].attempts == null and .data.rows[0].left > 3500'
}
found_by_a_whole_address() {
  ask guard.blocks.list "{\"search\":\"$NET6:12::abcd\",\"from\":0,\"size\":5}" \
    | jq -e ".data.total == 1 and .data.rows[0].network == \"$NET6:12::/64\" and .data.rows[0].attempts >= 10"
}

unblocks() {
  did guard.blocks.unblock "{\"service\":\"ssh\",\"network\":\"$NET4.11/32\"}" \
    && is_not_blocked ssh "$NET4.11" && reaches "$NET4.11" 22 \
    && [ "$(fail2ban-client get keel-guard-ssh banip "$NET4.11")" = 0 ]
}
root_unblocks_a_site() {
  "$KEEL" guard unblock ssh "$NET6:12::ffff" && is_not_blocked ssh "$NET6:12::1" \
    && reaches "$NET6:12::1" 22 && [ "$(fail2ban-client get keel-guard-ssh banip "$NET6:12::1")" = 0 ]
}
allows() {
  did guard.blocks.allow "{\"network\":\"$NET4.21\",\"note\":\"office\"}" && is_not_blocked mail "$NET4.21" \
    && reaches "$NET4.21" 993 && grep -F " $NET4.21/32" "$RULES/jail.d/keel-guard.conf" \
    && blocked ftp "$NET4.41" && blocked ssh "$NET4.11"
}
tunes() {
  did guard.blocks.tune '{"settings":{"attempts":3,"window":1800,"term":21600}}' \
    && [ "$(fail2ban-client get keel-guard-ssh maxretry)" = 6 ] \
    && [ "$(fail2ban-client get keel-guard-mail bantime)" = 21600 ] \
    && did guard.blocks.tune '{"settings":{"attempts":5,"window":600,"term":3600}}'
}

allows_a_friend() { nft list set inet "$TABLE" allowed4 | grep -F "$FRIEND"; }
is_back() { allows_a_friend && blocked ftp "$NET4.41" && blocked ssh "$NET4.13"; }
every_block_ends() {
  nft -j list table inet "$TABLE" | jq -e '
    [.nftables[].set | select(. != null) | select(.name | test("^(ssh|mail|ftp)")) | .elem[]?.elem.expires]
    | length > 0 and all(. != null and . <= 3600)'
}
flushed() {
  nft flush ruleset
  ! nft list table inet "$TABLE"
}

is_gone() {
  local file
  for file in "${OURS[@]}"; do
    [ ! -e "$RULES/$file" ] || return 1
  done
  ! nft list table inet "$TABLE" && [ "$(systemctl is-active fail2ban.service)" = inactive ] \
    && [ "$(systemctl is-enabled fail2ban.service)" = disabled ]
}
turns_off() { did guard.blocks.off '{}' && is_gone && looks '.state == "off" and .blocked == 0'; }
is_refused_beside_root() {
  printf '[DEFAULT]\nbantime = 10m\n' >"$RULES/jail.local"
  refused_as guard.refused.blocks_foreign guard.blocks.on "{\"allow\":[\"$FRIEND\"]}" \
    | grep -F "$RULES/jail.local" && looks '.state == "foreign"' && is_gone
  local status=$?
  rm -f "$RULES/jail.local"
  return "$status"
}
says_stopped() {
  systemctl stop fail2ban.service && looks '.state == "stopped" and .is_on' \
    && eventually 90 looks '.watch.problems[0].key == "guard.refused.blocks_stopped"'
}
uninstalls() {
  turns_on && "$KEEL" guard block ssh 203.0.113.81 && bash bin/deploy/uninstall.sh --yes </dev/null \
    && is_gone && [ ! -e "$STATE" ]
}

with_the_lines_of_the_log() {
  grep -qx 'auth_verbose = yes' "$DROP_IN" || printf 'auth_verbose = yes\n' >>"$DROP_IN"
  grep -qx 'xferlog_enable=YES' "$FTP_CONF" || printf 'xferlog_enable=YES\nsyslog_enable=YES\n' >>"$FTP_CONF"
  systemctl restart dovecot.service vsftpd.service
  looks '.services == ["ssh", "mail", "ftp"] and .unready == []'
}
without_the_lines_of_the_log() {
  sed -i '/^auth_verbose = yes$/d' "$DROP_IN"
  sed -i -e '/^xferlog_enable=/d' -e '/^syslog_enable=/d' "$FTP_CONF"
  looks '.state == "off" and .services == ["ssh"]
    and .unready == [{"service":"mail","lacks":"setup"},{"service":"ftp","lacks":"setup"}]'
}
reads_the_journal_of() { fail2ban-client get "keel-guard-$1" journalmatch | grep -F "$2"; }
reads_trusted_fields() {
  reads_the_journal_of ssh '_SYSTEMD_UNIT=ssh.service _UID=0' \
    && reads_the_journal_of mail '_SYSTEMD_UNIT=dovecot.service' \
    && reads_the_journal_of ftp '_SYSTEMD_UNIT=vsftpd.service'
}

collect() {
  cp /var/log/fail2ban.log out/logs/
  cp "$RULES/jail.d/keel-guard.conf" "out/logs/jail-$PART.conf"
  journalctl --no-pager -o short-iso --since "@$SINCE" -u ssh.service -u postfix.service -u dovecot.service \
    -u vsftpd.service -u fail2ban.service -u keel-privileged.service >"out/logs/services-$PART.log"
  dpkg-query -W -f '${Package} ${Version}\n' fail2ban openssh-server postfix dovecot-core vsftpd nftables \
    >out/logs/versions.txt
  nft list ruleset >"out/logs/ruleset-$PART.txt"
}
trap 'collect >>"$STAND_LOG" 2>&1 || true' EXIT

holds() {
  local number=$1 what=$2 hold=$3
  shift 3
  verdict "$number" "$what" "$hold" "it is not so; see the log" "$@"
}

before() {
  echo "--- setting up"
  packages >>"$STAND_LOG" 2>&1
  holds S1 "install.sh with the product panel and keel guard setup" "they end well" keel_with_panel
  holds S2 "a mailbox, an FTP login and a person of the system" "made" logins
  FTP_LOGIN=$(cut -d: -f1 /etc/vsftpd/keel/keel-panel-passwd | head -n 1)
  holds S3 "sshd with the settings of Debian" "takes passwords" takes_passwords
  guessers >>"$STAND_LOG" 2>&1

  echo "--- turning on"
  holds B1 "mail and FTP set up by an earlier release" "named as in need of a setup, not as protected" \
    without_the_lines_of_the_log
  holds B1 "the same with the lines of the log" "every service can be protected" with_the_lines_of_the_log
  holds B2 "turning on with no address to allow" "refused, nothing is changed" \
    refused_as guard.refused.blocks_no_entry guard.blocks.on '{}'
  holds B2 "after it" "no file, no table, no fail2ban" is_gone
  holds B3 "turning on with an address to allow" "on" turns_on
  holds B3 "what the agent says" "on, with the three services" \
    looks '.state == "on" and .services == ["ssh", "mail", "ftp"] and .is_manageable and .settings.attempts == 5'
  holds B3 "the jails" "read the units of systemd alone" reads_trusted_fields

  echo "--- guessing"
  expect_blocked B4 "sshd, root, IPv4" ssh ssh "$NET4.11" root
  expect_blocked B4 "sshd, a person of the system, IPv6" ssh ssh "$NET6:12::1" person
  expect_blocked B4 "sshd, a name nobody has, IPv4" ssh ssh "$NET4.13" nobody-here
  expect_blocked B4 "sshd, a name nobody has, IPv6" ssh ssh "$NET6:14::1" nobody-here
  expect_blocked B4 "sshd, a name nobody has and three keys before the password" ssh ssh-keys "$NET4.15" nobody-here
  expect_blocked B5 "dovecot on 993, a mailbox, IPv4" mail imaps "$NET4.21" "$MAILBOX"
  expect_blocked B5 "one connection to 993 held open, IPv6" mail imaps-held "$NET6:22::1" "$MAILBOX"
  expect_blocked B5 "postfix on 465, a mailbox, IPv4" mail smtps "$NET4.23" "$MAILBOX"
  expect_blocked B5 "postfix on 587, a name nobody has, IPv6" mail submission "$NET6:24::1" nobody@alpha.test
  expect_blocked B6 "vsftpd, a login of the panel, IPv4" ftp ftp "$NET4.41" "$FTP_LOGIN"

  echo "--- what a block closes"
  holds B7 "an address blocked from SSH" "the port of SSH is closed" is_cut "$NET4.11" 22
  holds B7 "the same address elsewhere" "mail and FTP are open" reaches_all "$NET4.11" 993 465 21
  holds B7 "an address blocked from mail" "every port with a password is closed" \
    is_cut_from "$NET4.21" 993 143 465 587
  holds B7 "the same address elsewhere" "SSH, FTP and port 25 are open" reaches_all "$NET4.21" 22 21 25
  holds B7 "another address of a blocked /64" "closed as well" is_cut "$NET6:12::2" 22
  holds B7 "an address of the next /64" "open" reaches "$NET6:16::1" 22
  holds B7 "a search by a whole IPv6 address" "finds its /64 with the attempts" found_by_a_whole_address
  holds B7 "every block in the kernel" "ends by itself within the term" every_block_ends

  echo "--- who is never blocked"
  holds B8 "an address of the allowlist guesses on" "not blocked" friend_guesses
  holds B8 "sign-ins from the server itself, as the mail client of the browser makes them" "not blocked" \
    from_the_server_itself
  holds B8 "root names the allowlist, the server or no address at all" "nothing is blocked" \
    root_blocks_nobody_of_ours
  holds B9 "lines a person of the system writes as sshd, dovecot and vsftpd" "are in the journal" forged
  holds B9 "who is blocked for them" "nobody; the same line of sshd itself counts" \
    nobody_is_blamed_for_forged_lines
  blames B10 "sshd, a login name that carries an address" ssh "$NET4.51" 203.0.113.51 \
    'x from 203.0.113.51 port 22 ssh2'
  blames B10 "dovecot, a login name that carries an address" imaps "$NET4.52" 203.0.113.52 \
    'x,203.0.113.52,sasl:plain): passwd-file: Password mismatch'
  blames B10 "postfix, a login name that carries an address" smtps "$NET4.53" 203.0.113.53 \
    'x,203.0.113.53,sasl:plain)<x>: passwd-file: unknown user'
  blames B10 "vsftpd, a login name that carries an address" ftp "$NET4.54" 203.0.113.54 \
    'x] FAIL LOGIN: Client "203.0.113.54"'
  blames B10 "vsftpd, the same behind 3900 letters" ftp "$NET4.55" 203.0.113.55 \
    "$(printf 'x%.0s' $(seq 3900))] FAIL LOGIN: Client \"203.0.113.55\""

  echo "--- letting go"
  holds B11 "unblocking in the panel" "the address is let in and fail2ban forgets it" unblocks
  expect_blocked B11 "the same guesser after that" ssh ssh "$NET4.11" root
  holds B11 "root unblocks a /64 by one address" "the /64 is let in and fail2ban forgets it" root_unblocks_a_site
  holds B12 "adding to the allowlist" "the address is let in, the other blocks stay" allows
  holds B12 "other settings" "fail2ban follows them" tunes
  holds B13 "a block root makes by hand" "the count of attempts is not known" without_a_count
  holds B14 "nft flush ruleset" "takes the table away" flushed
  holds B14 "after it" "the allowlist and the blocks are back" eventually 90 is_back
  holds B14 "the blocks after it" "end within the term" every_block_ends
  holds B14 "an address blocked before it" "closed again" is_cut "$NET4.41" 21
}

after() {
  guessers >>"$STAND_LOG" 2>&1
  echo "--- after the reboot"
  holds B15 "the allowlist and the blocks" "are back" eventually 120 is_back
  holds B15 "the blocks" "end within the term" every_block_ends
  holds B15 "an address blocked before the reboot" "closed" is_cut "$NET4.13" 22
  holds B15 "the allowlist" "let in" reaches "$FRIEND" 22
  echo "--- turning off"
  holds B16 "a stopped fail2ban" "said, and the watch names it" says_stopped
  holds B16 "turning on again" "on" turns_on
  holds B16 "what the agent says" "on" looks '.state == "on"'
  holds B17 "turning off" "no file, no table, no fail2ban, nobody is blocked" turns_off
  holds B17 "an address that was blocked" "let in" reaches_all "$NET4.13" 22 21
  holds B18 "settings of root for fail2ban" "turning on is refused and names the file" is_refused_beside_root
  holds B19 "uninstall.sh" "no file, no table, no state, no fail2ban" uninstalls
}

{ "$PART"; } 2>&1 | tee "out/transcript-$PART.txt"
grep -E '^(ok|FAIL|note) ' "out/transcript-$PART.txt" >>out/results.txt
cat "out/transcript-$PART.txt" >>out/transcript.txt
collect >>"$STAND_LOG" 2>&1 || true
cat out/logs/versions.txt
