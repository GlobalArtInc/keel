#!/usr/bin/env bash
set -euo pipefail

RULES=/etc/ssh/sshd_config.d/keel-panel-access.conf
CONFIG=/etc/ssh/sshd_config
OWN=/etc/ssh/sshd_config.d/10-own.conf
POLICY=/etc/keel/agent.yaml
LIB=/var/lib/keel-access
STALE=/run/keel-setup/ssh.service.stale
WORK=$(mktemp -d)
KEY=$WORK/key
SAID=$WORK/said
PASSWORD=of-the-stand
PORT=2200
PORT_BACK=2201
PORT_OF_BLOG=2202
DOOR=22
SS=/usr/bin/ss
FROM=()
SERVICE_OF_THE_STAND=/etc/systemd/system/ssh.service.d/stand.conf
LOOPBACK_WITHOUT_IPV6=/proc/sys/net/ipv6/conf/lo/disable_ipv6
SOCKET_OF_THE_STAND=/etc/systemd/system/ssh.socket.d/stand.conf
SSH=(ssh -F none -i "$KEY" -o IdentitiesOnly=yes -o StrictHostKeyChecking=no
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=10)
KEY_ALONE=(-o BatchMode=yes)
PASSWORD_ALONE=(-o PubkeyAuthentication=no -o NumberOfPasswordPrompts=1)
export SSH_ASKPASS=$WORK/askpass SSH_ASKPASS_REQUIRE=force
failed=0

leave() {
  local job
  for job in $(jobs -p); do
    kill "$job" 2>/dev/null || true
  done
}
trap leave EXIT

part() { printf '== %s\n' "$*"; }

check() {
  local what=$1
  shift
  if "$@" >"$WORK/check" 2>&1; then
    printf 'ok: %s\n' "$what"
  else
    printf 'FAIL: %s\n' "$what"
    tail -n 20 "$WORK/check"
    failed=1
  fi
}

not() { ! "$@"; }

by_key() { "${SSH[@]}" -p "$DOOR" "${KEY_ALONE[@]}" "$1@127.0.0.1" "${@:2}" </dev/null; }

by_password() { "${SSH[@]}" -p "$DOOR" "${PASSWORD_ALONE[@]}" "$1@127.0.0.1" "${@:2}" </dev/null; }

runs_commands() { by_key "$1" echo ran | grep -qx ran; }

tunnels() {
  local pid line='' deadline=$((SECONDS + 6)) way=("${KEY_ALONE[@]}") side=-L port=$PORT
  case ${2:-} in
    by-password) way=("${PASSWORD_ALONE[@]}") ;;
    back) side=-R port=$PORT_BACK ;;
  esac
  "${SSH[@]}" -p "$DOOR" "${way[@]}" -o ExitOnForwardFailure=yes -N "$side" "127.0.0.1:$port:127.0.0.1:$DOOR" \
    "$1@127.0.0.1" </dev/null &
  pid=$!
  while [ "$SECONDS" -lt "$deadline" ] && kill -0 "$pid" 2>/dev/null; do
    if { read -r -t 2 line <"/dev/tcp/127.0.0.1/$port"; } 2>/dev/null && [[ $line == SSH-* ]]; then
      break
    fi
    sleep 0.2
  done
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  [[ $line == SSH-* ]]
}

lends_an_agent() {
  SSH_AUTH_SOCK=$WORK/agent "${SSH[@]}" -p "$DOOR" "${KEY_ALONE[@]}" -A "$1@127.0.0.1" \
    'test -S "$SSH_AUTH_SOCK"' </dev/null
}

lists_files() {
  printf 'ls\n' | sftp "${SSH[@]:1}" -P "$DOOR" -b - "$1@127.0.0.1" | grep -q a-file
}

open_session() {
  touch "$WORK/$1.in"
  tail -n +1 -f "$WORK/$1.in" | "${SSH[@]}" -p "$DOOR" "${KEY_ALONE[@]}" "${@:3}" "${2:-root}@127.0.0.1" cat \
    >"$WORK/$1.out" &
}

greets() { timeout 5 bash -c 'read -r line <"/dev/tcp/$1/$2" && [[ $line == SSH-* ]]' bash "$1" "$2"; }

falls_silent() {
  local deadline=$((SECONDS + 10))
  while greets "$1" "$2" 2>/dev/null; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 0.5
  done
}

ends_the_sessions_it_named() { bash -c "$(sed -n 's/^note: .* sessions of these accounts: //p' "$SAID")"; }

session_answers() {
  local deadline=$((SECONDS + 10))
  echo "$2" >>"$WORK/$1.in"
  until grep -qx "$2" "$WORK/$1.out"; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 0.2
  done
}

snapshot() { sshd -T -C "user=$1,host=192.0.2.7,addr=192.0.2.7,laddr=192.0.2.8,lport=22"; }

rereads() { journalctl --no-pager -u ssh.service | grep -c 'Received SIGHUP' || true; }

standing() { printf '%s %s\n' "$(systemctl show -p MainPID --value ssh.service)" "$(rereads)"; }

setup() { "${FROM[@]}" /usr/local/bin/keel panel setup ssh "$@" >"$SAID" 2>&1 </dev/null; }

says() { grep -qF -- "$1" "$SAID"; }

changes_nothing() {
  local words=$1 before
  before=$(standing)
  setup && cat "$SAID" && says "$words" && grep -qx 'nothing to change' "$SAID" && [ "$(standing)" = "$before" ]
}

refuses() {
  local words=$1 before after code=0
  shift
  before=$(standing)
  setup "$@" || code=$?
  after=$(standing)
  cat "$SAID"
  [ "$code" -ne 0 ] && grep -qF -- "$words" "$SAID" && [ "$before" = "$after" ] \
    && [ ! -e "$STALE" ]
}

refuses_and_leaves_nothing() { refuses "$@" && [ ! -e "$RULES" ]; }

wait_for_sshd() {
  local deadline=$((SECONDS + 20))
  until by_key root true 2>/dev/null; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 0.5
  done
}

give_keys() {
  for account in shop blog; do
    install -m 0644 "$KEY.pub" "$LIB/keys/$account"
  done
}

purge() {
  local code=0
  "${FROM[@]}" bash "$WORK/purge" >"$SAID" 2>&1 || code=$?
  cat "$SAID"
  [ "$code" = 0 ] && not grep -qE 'sshd has not been made|warning: sshd|does not run' "$SAID"
}

begin_again() {
  systemctl reset-failed ssh.service
  check "uninstall.sh --purge takes the rules back and sshd works without them" purge
  cp /etc/keel/agent.yaml.before-ssh "$POLICY"
}

cut_short() {
  groupadd --system keel-panel-shell
  groupadd --system keel-panel-clients
  gpasswd -M shop,blog keel-panel-clients >/dev/null
  touch "$STALE"
  install -m 0644 "$WORK/rules" "$RULES"
}

is_refused_and_leaves_the_rules() {
  not setup && grep -qF ': blog. Run' "$SAID" && [ "$(standing)" = "$before" ] \
    && cmp "$WORK/rules" "$RULES" && [ -e "$STALE" ]
}

purge_does_not_touch_sshd() {
  local before
  before=$(standing)
  not purge && [ ! -e "$RULES" ] && [ "$(standing)" = "$before" ] \
    && says "sshd has not been made to read its files again" && says "$1"
}

is_refused_while_the_rules_are_unread() {
  local before
  before=$(standing)
  touch "$STALE"
  not setup && says "$1" && [ "$(standing)" = "$before" ] && [ -e "$STALE" ] && rm "$STALE"
}

purge_leaves_sshd_alone() {
  not purge && [ ! -e "$RULES" ] && says 'warning: ssh.service does not run'
}

is_refused_and_takes_the_rules_away() {
  not setup --keep-shell blog && cat "$SAID" && [ ! -e "$RULES" ] && [ ! -e "$STALE" ] \
    && grep -qF 'sshd runs without them now and answers' "$SAID" \
    && not grep -q 'access: ' "$POLICY"
}

settings_of() {
  install -D -m 0644 /dev/stdin "$1"
  systemctl daemon-reload
}

no_settings_of() {
  rm "$1"
  systemctl daemon-reload
}

own_key() {
  local home
  home=$(getent passwd "$1" | cut -d: -f6)
  install -d -m 0700 -o "$1" -g "$(id -g "$1")" "$home/.ssh"
  install -m 0600 -o "$1" -g "$(id -g "$1")" "$KEY.pub" "$home/.ssh/authorized_keys"
}

part "accounts: root, anna who administers, shop without a shell and blog with one"
printf '%s\n' 'eval "$(sed "\$d" /deploy/uninstall.sh)"' 'set -Eeuo pipefail' remove_access >"$WORK/purge"
ssh-agent -D -a "$WORK/agent" >/dev/null &
ssh-keygen -q -t ed25519 -N '' -f "$KEY"
printf '#!/bin/sh\necho %s\n' "$PASSWORD" >"$WORK/askpass"
chmod 0755 "$WORK" "$WORK/askpass"
useradd -m -s /bin/bash -G sudo anna
install -d /var/www
useradd -m -d /var/www/shop -u 100001 -s /usr/sbin/nologin shop
useradd -m -d /var/www/blog -u 100002 -s /bin/bash blog
for account in root anna shop blog; do
  own_key "$account"
done
printf '%s\n' "anna:$PASSWORD" "shop:$PASSWORD" "blog:$PASSWORD" | chpasswd
install -D -m 0644 /deploy/agent.yaml "$POLICY"
if sshd -T | grep -q '^persourcepenalties '; then
  echo 'PerSourcePenalties no' >/etc/ssh/sshd_config.d/00-stand.conf
  systemctl reload ssh.service
fi
wait_for_sshd
cp "$CONFIG" "$WORK/sshd_config"
echo 0 >"$LOOPBACK_WITHOUT_IPV6"
check "sshd answers over IPv6 too" greets ::1 "$DOOR"

part "13 before the setup: a site without a shell reaches the ports of the server"
check "shop forwards a port with a key in its own directory" tunnels shop
check "shop forwards a port with its password" tunnels shop by-password
check "shop opens a port of the server for itself" tunnels shop back
check "blog lends its agent to the server" lends_an_agent blog
check "blog runs a command with a key in its own directory" runs_commands blog
check "blog runs a command with its password" by_password blog true

part "15 a server the setup is not sure about keeps its sshd"
mv "$SS" "$WORK/ss"
check "no ss" refuses_and_leaves_nothing 'run apt-get install iproute2' --keep-shell blog
mv "$WORK/ss" "$SS"
check "a check passes" setup --check --keep-shell blog
check "and changes nothing" test ! -e "$RULES" -a -z "$(getent group keel-panel-clients keel-panel-shell)"
echo 'NoSuchWord yes' >"$OWN"
check "a broken file of somebody else" refuses_and_leaves_nothing 'does not accept' --keep-shell none
echo 'Match User shop
  AuthorizedKeysFile .ssh/authorized_keys' >"$OWN"
check "18 a Match of the administrator before the rules" \
  refuses_and_leaves_nothing "line 2 of $OWN" --keep-shell none
rm "$OWN"
sed -i '/^Include/d' "$CONFIG"
check "no Include" refuses_and_leaves_nothing 'does not include' --keep-shell none
cp "$WORK/sshd_config" "$CONFIG"
echo 'AllowGroups root sudo' >>"$CONFIG"
check "AllowGroups without the accounts of the sites" \
  refuses_and_leaves_nothing 'lets in no account of the panel' --keep-shell none
cp "$WORK/sshd_config" "$CONFIG"
check "a shell nobody has decided about" refuses_and_leaves_nothing ': blog. Run'
gpasswd -a shop sudo >/dev/null
check "an administrator among the accounts of the sites" \
  refuses_and_leaves_nothing 'shop has a number of the accounts of the panel' --keep-shell none
gpasswd -d shop sudo >/dev/null
echo 'shop ALL=(ALL) NOPASSWD: ALL' | install -m 0440 /dev/stdin /etc/sudoers.d/shop
check "a person who administers by a line of sudoers alone" \
  refuses_and_leaves_nothing 'shop has a number of the accounts of the panel and may run commands by sudo' --keep-shell none
rm /etc/sudoers.d/shop
useradd -m -u 100003 -s /bin/bash ivan
check "a person with a shell and a home of their own" \
  refuses_and_leaves_nothing 'ivan has a number of the accounts of the panel and has a shell and the home /home/ivan' --keep-shell none
userdel -r ivan 2>/dev/null
check "and all of this leaves no groups behind" test -z "$(getent group keel-panel-clients keel-panel-shell)"

part "14 the setup with an open session of root"
for account in root anna; do
  snapshot "$account" >"$WORK/$account.before"
done
open_session early
check "the session answers before" session_answers early one
open_session former blog -L "127.0.0.1:$PORT_OF_BLOG:127.0.0.1:$DOOR"
check "a session of blog answers too" session_answers former one
before=$(standing)
check "the setup passes" setup --keep-shell blog
cat "$SAID"
check "and says that earlier changes of the files take effect too" says 'note: sshd reads all of its files again'
check "and what they say of root" grep -qE 'for root they say permitrootlogin [a-z-]+, passwordauthentication yes$' "$SAID"
check "sshd is the same process and has read its files once more" \
  test "$(standing)" = "${before% *} $((${before#* } + 1))"
check "the session answers after" session_answers early two
check "the setup names the account with an open session" says 'have sessions of SSH open: blog.'
check "and does not end it" session_answers former two
check "and its port works on" greets 127.0.0.1 "$PORT_OF_BLOG"
check "the command it gives ends the session" ends_the_sessions_it_named
check "and the port with it" falls_silent 127.0.0.1 "$PORT_OF_BLOG"
check "and leaves the session of root alone" session_answers early three
for account in root anna; do
  snapshot "$account" >"$WORK/$account.after"
  check "sshd treats $account as before, byte for byte" cmp "$WORK/$account.before" "$WORK/$account.after"
done
check "root logs in by a key" by_key root true
check "anna logs in by a key" by_key anna true
check "anna logs in by a password" by_password anna true

part "13 after the setup"
check "shop does not forward a port any more" not tunnels shop
check "shop does not log in by a password" not tunnels shop by-password
check "shop opens no port of the server" not tunnels shop back
check "blog does not log in with the key in its own directory" not by_key blog true
check "blog does not log in by a password" not by_password blog true
give_keys
install -d -m 0755 "$LIB/roots/shop"
touch "$LIB/roots/shop/a-file"
check "shop comes in for files by a key of keel" lists_files shop
check "shop runs no command by it" not runs_commands shop
check "shop forwards no port by it" not tunnels shop
check "blog keeps its shell by a key of keel" runs_commands blog
check "blog forwards no port by it" not tunnels blog
check "shop opens no port of the server by it" not tunnels shop back
check "blog opens no port of the server by it" not tunnels blog back
check "blog does not lend its agent by it" not lends_an_agent blog

part "17 a repeat and an upgrade of the server of SSH"
sums() { sha256sum "$RULES" "$POLICY" /etc/group /etc/gshadow "$CONFIG"; }
sums >"$WORK/sums"
before=$(standing)
check "a repeat passes" setup
check "and says that there is nothing to do" grep -qx 'nothing to change' "$SAID"
check "and changes nothing" test "$(standing) $(sums | cmp - "$WORK/sums" && echo same)" = "$before same"
upgrade() {
  apt-get install -y -q --reinstall openssh-server </dev/null >"$SAID" 2>&1 \
    && ! grep -qi 'configuration file' "$SAID" && [ ! -e "$CONFIG.ucf-dist" ]
}
apt-get update -q >/dev/null
check "the package comes again and asks nothing" upgrade
wait_for_sshd
check "the rules are the same" test "$(sums | cmp - "$WORK/sums" && echo same)" = same
check "shop still forwards no port" not tunnels shop
check "a repeat still has nothing to do" setup
check "and says so" grep -qx 'nothing to change' "$SAID"

part "18 a Match of the administrator that comes later in time and earlier in the files"
echo 'Match User shop
  AllowTcpForwarding yes' >"$OWN"
check "the repeat names the line" refuses "line 2 of $OWN"
check "and leaves the rules" test -e "$RULES"
rm "$OWN"

part "the file of keel in other hands"
cp "$RULES" "$WORK/rules"
echo 'PermitRootLogin yes' >>"$RULES"
check "a line of somebody else in it is refused" refuses "somebody has changed $RULES"
check "and stays" grep -qx 'PermitRootLogin yes' "$RULES"
install -m 0666 -o shop -g shop "$WORK/rules" "$RULES"
check "a repeat takes a file with other rights back" setup
check "for root alone" test "$(stat -c '%U:%G %a' "$RULES")" = 'root:root 644'

part "what uninstall.sh --purge leaves to the administrator"
echo 'PermitRootLogin yes' >>"$RULES"
echo kept >"${RULES%.conf}.changed"
check "lines of somebody else are kept beside" purge_does_not_touch_sshd "kept as ${RULES%.conf}.changed.2,"
check "to the last byte" cmp <(cat "$WORK/rules"; echo 'PermitRootLogin yes') "${RULES%.conf}.changed.2"
check "and over no other file" grep -qx kept "${RULES%.conf}.changed"
rm "${RULES%.conf}.changed" "${RULES%.conf}.changed.2"
check "shop is let in by the general rules at once, though sshd still has those of keel" tunnels shop
check "and by its password" tunnels shop by-password
install -m 0644 "$WORK/rules" "$RULES"
mv "$SS" "$WORK/ss"
check "without ss sshd is left alone" purge_does_not_touch_sshd 'Run apt-get install iproute2'
mv "$WORK/ss" "$SS"
echo 'PermitRootLogin no' >"$OWN"
check "from elsewhere the setup says what the files say of root" setup --check --keep-shell blog
check "word for word" says 'for root they say permitrootlogin no, passwordauthentication yes'
FROM=(by_key root)
check "a session of root that could not come back is refused" \
  refuses_and_leaves_nothing 'the files of sshd say permitrootlogin no, which keeps root out' --keep-shell blog
install -m 0644 "$WORK/rules" "$RULES"
check "and uninstall.sh leaves sshd alone in it" purge_does_not_touch_sshd 'its files say permitrootlogin no, which'
echo 'AllowUsers anna shop blog' >"$OWN"
check "a session of root the files name no more is refused" \
  refuses_and_leaves_nothing 'the files of sshd say allowusers anna, allowusers shop, allowusers blog, which' --keep-shell blog
install -m 0644 "$WORK/rules" "$RULES"
check "and uninstall.sh leaves sshd alone in that too" \
  purge_does_not_touch_sshd 'its files say allowusers anna, allowusers shop, allowusers blog, which'
FROM=()
check "root logs in" by_key root true
rm "$OWN"
systemctl reload ssh.service
wait_for_sshd

part "an interrupted setup, on a server without IPv6"
echo 1 >"$LOOPBACK_WITHOUT_IPV6"
check "sshd does not answer over IPv6" not greets ::1 "$DOOR"
rm "$LIB/roots/shop/a-file"
begin_again
cut_short
before=$(standing)
check "sshd has not read the rules of a setup that was cut short" tunnels shop
check "a repeat that is refused leaves them" is_refused_and_leaves_the_rules
check "a repeat finishes it" setup --keep-shell blog
check "sshd is the same process and has read its files once more" \
  test "$(standing)" = "${before% *} $((${before#* } + 1))"
check "shop forwards no port any more" not tunnels shop
check "with the class and without the mark" test "$(grep -c 'access: { shell: allow }' "$POLICY")" = 1 -a ! -e "$STALE"
give_keys
check "blog keeps its shell" runs_commands blog
begin_again
cut_short
rm "$STALE"
systemctl restart ssh.service
wait_for_sshd
check "a server that starts with such rules lets root in" by_key root true
check "and anna by a password" by_password anna true
for account in root anna; do
  snapshot "$account" >"$WORK/$account.after"
  check "and treats $account as before, byte for byte" cmp "$WORK/$account.before" "$WORK/$account.after"
done
check "and shop has no way in" not tunnels shop

part "an sshd that dies when it is made to read its files"
begin_again
settings_of "$SERVICE_OF_THE_STAND" <<'EOT'
[Service]
ExecReload=
ExecReload=/bin/kill -TERM $MAINPID
EOT
open_session dying
check "the session answers before" session_answers dying one
check "the setup says so and takes the rules away" is_refused_and_takes_the_rules_away
check "root comes in" by_key root true
check "the session answers after" session_answers dying two
no_settings_of "$SERVICE_OF_THE_STAND"

part "16 a service that is stopped and a socket at an address of its own"
systemctl stop ssh.service
check "a stopped service is not started" refuses 'start ssh.service and run' --keep-shell blog
check "and stays stopped" not systemctl is-active --quiet ssh.service
settings_of "$SOCKET_OF_THE_STAND" <<'EOT'
[Socket]
ListenStream=
ListenStream=127.0.0.1:2222
EOT
systemctl enable --now ssh.socket 2>/dev/null
DOOR=2222
check "nobody has come yet and no sshd runs" not systemctl is-active --quiet ssh.service
check "a check passes" setup --check --keep-shell blog
open_session late
check "a session through the socket answers" session_answers late one
settings_of "$SERVICE_OF_THE_STAND" <<'EOT'
[Service]
KillMode=control-group
EOT
check "a stop that would end the sessions is refused" \
  refuses_and_leaves_nothing 'KillMode=control-group' --keep-shell blog
no_settings_of "$SERVICE_OF_THE_STAND"
check "the setup passes" setup --keep-shell blog
cat "$SAID"
check "the session answers after" session_answers late two
check "root logs in by a key" by_key root true
check "anna logs in by a password" by_password anna true
check "shop forwards no port by the new rules" not tunnels shop
give_keys
check "blog runs a command by them" runs_commands blog
check "uninstall.sh --purge takes the rules back" purge
check "the session still answers" session_answers late three
check "and shop forwards a port again" tunnels shop

part "a socket that is switched off while its sshd runs"
begin_again
systemctl disable --now ssh.socket 2>/dev/null
check "its sshd goes on" by_key root true
open_session left
check "a session answers" session_answers left one
check "a restart would close the port, so the setup does not begin" \
  refuses_and_leaves_nothing 'listens on 127.0.0.1:2222 now' --keep-shell blog
check "root logs in at the port" by_key root true
install -m 0644 "$WORK/rules" "$RULES"
check "uninstall.sh --purge warns and does not close the port" \
  purge_does_not_touch_sshd 'listens on 127.0.0.1:2222,'
check "root logs in at the port" by_key root true
printf 'ListenAddress %s\n' 127.0.0.1:2222 192.0.2.9:22 >"$OWN"
check "an address of another server in the files" \
  refuses_and_leaves_nothing '192.0.2.9:22 is not an address of this server' --keep-shell blog
echo 'ListenAddress 127.0.0.1:2222' >"$OWN"
check "with the port in the files the setup passes" setup --keep-shell blog
cat "$SAID"
check "with a restart of the service" grep -qx '==> restart ssh.service' "$SAID"
check "the session answers after" session_answers left two
check "root logs in by a key at the same port" by_key root true
check "anna logs in by a password" by_password anna true
check "shop forwards no port" not tunnels shop
no_settings_of "$SOCKET_OF_THE_STAND"
rm "$OWN"
check "a repeat warns of a port that has left the files since" \
  changes_nothing 'note: sshd listens on 127.0.0.1:2222 now and its files name '
check "and does not close it when sshd has rules to read" is_refused_while_the_rules_are_unread 'listens on 127.0.0.1:2222 now'
check "shop forwards no port yet" not tunnels shop
check "uninstall.sh --purge does not close it either" purge_does_not_touch_sshd 'listens on 127.0.0.1:2222,'
check "shop is let in by the general rules at once" tunnels shop
check "root logs in at the port" by_key root true

part "a socket at the port of the package, for IPv4 and IPv6 at once"
begin_again
echo 0 >"$LOOPBACK_WITHOUT_IPV6"
systemctl stop ssh.service
systemctl enable --now ssh.socket 2>/dev/null
DOOR=22
listens() { ss -H -l -t -n | awk '{ print $4 }' | sort -u; }
check "it is one socket for both" grep -qx '\*:22' <(listens)
check "root logs in" by_key root true
open_session both
check "a session answers" session_answers both one
check "the setup passes" setup --keep-shell blog
cat "$SAID"
check "with a stop of the service" grep -qx '==> stop ssh.service' "$SAID"
check "the session answers after" session_answers both two
check "root logs in by a key" by_key root true
check "and sshd answers over IPv6" greets ::1 "$DOOR"
check "shop forwards no port" not tunnels shop
check "a repeat has nothing to do" changes_nothing 'nothing to change'
systemctl disable --now ssh.socket 2>/dev/null
systemctl restart ssh.service
wait_for_sshd

part "the way back"
install -d "$LIB/roots/blog"
mount --bind /var/www/blog "$LIB/roots/blog"
before=$(rereads)
check "uninstall.sh --purge takes the rules back" purge
check "sshd has read its files once more" test "$(rereads)" -eq $((before + 1))
check "the rules, the groups and the keys are gone" \
  test -z "$(ls -d "$RULES" "$LIB/keys" "$LIB/roots/shop" 2>/dev/null; getent group keel-panel-clients keel-panel-shell)"
check "the files of a site mounted there stay" test -e /var/www/blog/.ssh/authorized_keys
check "root comes in" by_key root true
check "and shop has what it had before keel" tunnels shop

part "an sshd that ssh.service does not know of"
systemctl stop ssh.service
install -d -m 0755 /run/sshd
/usr/sbin/sshd
check "the setup does not advise a start that would close SSH" \
  refuses_and_leaves_nothing 'ssh.service does not know of it' --keep-shell blog
check "and root comes in" by_key root true
install -m 0644 "$WORK/rules" "$RULES"
check "uninstall.sh --purge says so and leaves that sshd alone" purge_leaves_sshd_alone
check "and root still comes in" by_key root true

exit "$failed"
