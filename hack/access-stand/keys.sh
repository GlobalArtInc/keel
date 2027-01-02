#!/usr/bin/env bash
set -euo pipefail

REBOOT=75
SOCKET=/run/keel/agent.sock
AGENT=keel-privileged.service
POLICY=/etc/keel/agent.yaml
LIB=/var/lib/keel-access
LINGER=/var/lib/systemd/linger
KEPT=/var/lib/keel-stand
WWW=/var/www
PORT=2200
PORT_BACK=2201
LISTENER=/run/stand.sock
TUN=/dev/net/tun
MARK='a page of'
work=$(mktemp -d)
OPTIONS=(-F none -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=no
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=10)
failed=0

# shellcheck disable=SC2329
leave() {
  local job
  for job in $(jobs -p); do
    kill "$job" 2>/dev/null || true
  done
}
trap leave EXIT

part() { printf '== %s %s\n' "$(date -u +%T)" "$*"; }

check() {
  local what=$1 code
  shift
  set +e
  (set -e; trap leave EXIT; "$@") >"$work/check" 2>&1
  code=$?
  set -e
  if [ "$code" -eq 0 ]; then
    printf 'ok: %s\n' "$what"
  else
    printf 'FAIL: %s\n' "$what"
    tail -n 30 "$work/check"
    failed=1
  fi
}

not() { ! "$@"; }

same() {
  [ "$1" = "$2" ] || { printf 'there is %s and not %s\n' "$1" "$2"; return 1; }
}

within() {
  local deadline=$((SECONDS + $1))
  shift
  until "$@" >/dev/null 2>&1; do
    [ "$SECONDS" -lt "$deadline" ] || { echo "it does not come to pass: $*"; return 1; }
    sleep 0.3
  done
}

ask() {
  local args=${2:-"{}"} line
  line=$(jq -cn --arg op "$1" --argjson args "$args" \
    '{id: 1, op: $op, actor: {login: "stand", level: "admin"}, request_id: "stand", product: "panel", args: $args}')
  # shellcheck disable=SC2016
  runuser -u keel -- perl -MIO::Socket::UNIX -e '
    my ($path, $line) = @ARGV;
    my $agent = IO::Socket::UNIX->new(Peer => $path) or die "the agent does not answer: $!\n";
    print {$agent} $line, "\n";
    $agent->flush;
    print scalar readline $agent;
  ' "$SOCKET" "$line" >"$work/answer" || return 1
  [ -s "$work/answer" ] || { echo 'the agent said nothing' >&2; return 1; }
  if jq -e '.ok' "$work/answer" >/dev/null; then
    jq -c '.data' "$work/answer"
  else
    jq -r '.error | "\(.key) \(.detail // .message // "")"' "$work/answer" >&2
    return 1
  fi
}

account() { ask host.user.create "{\"name\": \"$1\", \"home\": {\"root\": \"www\", \"name\": \"$1\"}}" >/dev/null; }

deletes() { ask host.user.delete "{\"name\": \"$1\", \"remove_home\": true}"; }

seen() { ask hosting.access.look | jq -c --arg name "$1" '.accounts[] | select(.account == $name)'; }

problems() { ask hosting.access.look | jq -r '.round.problems[]'; }

put_over() {
  local over=$1 name=$2 shell=$3 key keys='[]'
  for key in "${@:4}"; do
    keys=$(jq -c --arg id "01J9Q3W6B1R8N5X2K4T7M0000$key" --arg key "$(cat "$KEPT/key$key.pub")" \
      '. + [{id: $id, key: $key}]' <<<"$keys")
  done
  ask hosting.access.put "$(jq -cn --arg name "$name" --argjson over "${over:-null}" --argjson shell "$shell" \
    --argjson keys "$keys" '{account: $name, over: $over, closed: false, shell: $shell, keys: $keys}')"
}

put() { put_over "$(seen "$1" | jq -c '.fingerprint')" "$@" >/dev/null; }

suspend() {
  ask hosting.access.put "$(jq -cn --arg name "$1" '{account: $name, over: null, closed: true, shell: false, keys: []}')"
}

by() { ssh "${OPTIONS[@]}" -i "$KEPT/key$1" "${@:3}" "$2@127.0.0.1" </dev/null; }

runs() { ssh "${OPTIONS[@]}" -i "$KEPT/key$1" "$2@127.0.0.1" "$3" </dev/null; }

runs_commands() { runs "$1" "$2" 'echo ran' | grep -qx ran; }

files() { sftp "${OPTIONS[@]}" -i "$KEPT/key$1" "${@:3}" -b - "$2@127.0.0.1"; }

enters() { printf 'get index.html %s\n' "$work/got" | files "$1" "$2" && grep -qx "$MARK $2" "$work/got"; }

is_kept_out() { not files "$1" "$2" </dev/null 2>"$work/said" && cat "$work/said" && grep -q 'Permission denied' "$work/said"; }

is_mounted() { grep -qF " $LIB/roots/$1$WWW/$1 " /proc/self/mountinfo; }

processes_of() { ps -o pid=,args= -u "$1" || true; }

is_gone() {
  local name=$1 uid=$2
  same "$(find "$LIB" "$LINGER" -name "*$name*" | paste -sd' ')" '' \
    && not grep -qF "/$name" /proc/self/mountinfo \
    && not grep -qF "/$name" /proc/1/mountinfo \
    && same "$(processes_of "$uid")" '' \
    && not pgrep -f "^sshd(-session)?: $name( |@)" \
    && not test -e "/etc/systemd/system/user-$uid.slice.d" \
    && not grep -qE "^keel-panel-[a-z]+:.*[:,]$name(,|\$)" /etc/group
}

uploads() {
  (cd "$KEPT" && printf 'put big %s\n' "${3:-big}" | files "$1" "$2" -l 4000) >"$work/upload" 2>&1 &
  echo $! >"$work/uploading"
  within 20 test -s "$WWW/$2/${3:-big}"
}

is_cut() {
  local code=0
  within 15 not kill -0 "$(cat "$work/uploading")"
  wait "$(cat "$work/uploading")" || code=$?
  cat "$work/upload"
  [ "$code" -ne 0 ]
  [ "$(stat -c %s "$WWW/$1/big" 2>/dev/null || echo 0)" -lt "$(stat -c %s "$KEPT/big")" ]
}

first_line() { timeout 5 bash -c 'read -r line <"/dev/tcp/127.0.0.1/$1" && printf "%s\n" "$line"' bash "$1"; }

through_socks() {
  # shellcheck disable=SC2016
  timeout 5 bash -c '
    exec 3<>"/dev/tcp/127.0.0.1/$1"
    printf "\004\001\000\026\177\000\000\001\000" >&3
    head -c 8 <&3 >/dev/null
    read -r line <&3 && printf "%s\n" "$line"' bash "$1"
}

reaches() {
  local key=$1 name=$2 kind=$3 probe=(first_line "$PORT") way pid line='' deadline=$((SECONDS + 6))
  case $kind in
    port) way=(-L "127.0.0.1:$PORT:127.0.0.1:22") ;;
    back) way=(-R "127.0.0.1:$PORT_BACK:127.0.0.1:22") probe=(first_line "$PORT_BACK") ;;
    any) way=(-D "127.0.0.1:$PORT") probe=(through_socks "$PORT") ;;
    socket) way=(-L "127.0.0.1:$PORT:$LISTENER") ;;
    socket-back) way=(-R "/tmp/stand-$name.sock:127.0.0.1:22") probe=(test -S "/tmp/stand-$name.sock") ;;
  esac
  ssh "${OPTIONS[@]}" -i "$KEPT/key$key" -o ExitOnForwardFailure=yes -N "${way[@]}" "$name@127.0.0.1" </dev/null &
  pid=$!
  while [ "$SECONDS" -lt "$deadline" ] && kill -0 "$pid" 2>/dev/null; do
    if line=$("${probe[@]}" 2>/dev/null) && { [ "$kind" = socket-back ] || [[ $line == SSH-* ]]; }; then
      kill "$pid"
      wait "$pid" 2>/dev/null || true
      rm -f "/tmp/stand-$name.sock"
      return
    fi
    sleep 0.2
  done
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  return 1
}

serve() {
  # shellcheck disable=SC2016
  perl -MIO::Socket::UNIX -e '
    my $server = IO::Socket::UNIX->new(Local => $ARGV[0], Listen => 5) or die "$!\n";
    chmod 0666, $ARGV[0];
    while (my $client = $server->accept) { print $client "SSH-of the stand\n"; close $client }' "$LISTENER" &
  within 10 test -S "$LISTENER"
}

is_lent_an_agent() {
  runs "$1" "$2" true
  # shellcheck disable=SC2016
  SSH_AUTH_SOCK=$work/agent ssh "${OPTIONS[@]}" -i "$KEPT/key$1" -A "$2@127.0.0.1" 'test -S "$SSH_AUTH_SOCK"' </dev/null
}

shows_windows() {
  runs "$1" "$2" true
  DISPLAY=:0 by "$1" "$2" -Y >"$work/windows" 2>&1 || true
  cat "$work/windows"
  not grep -q 'X11 forwarding request failed' "$work/windows"
}

has_no_tunnel() {
  by "$1" "$2" -v -w any:any >"$work/tunnel" 2>&1 || true
  grep -q 'rejected tunnel device forwarding' "$work/tunnel" || { cat "$work/tunnel"; return 1; }
}

prepares() {
  local number name
  apt-get update -q
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends libpam-systemd xauth
  systemctl restart dbus.service systemd-logind.service
  useradd --system --user-group --shell /usr/sbin/nologin keel
  mkdir -p /opt/keel/bin /etc/keel "$WWW" "$KEPT" "$LINGER"
  ln -s /usr/local/bin/keel /opt/keel/bin/current
  cp /deploy/agent.yaml "$POLICY"
  cp "/deploy/systemd/$AGENT" /etc/systemd/system/
  systemctl daemon-reload
  systemctl enable --quiet --now "$AGENT"
  for number in 1 2 3; do
    ssh-keygen -q -t ed25519 -N '' -C "stand $number" -f "$KEPT/key$number"
  done
  head -c 200M /dev/zero >"$KEPT/big"
  useradd -m -s /bin/bash -G sudo anna
  install -d -m 0700 -o anna -g anna /home/anna/.ssh
  install -m 0600 -o anna -g anna "$KEPT/key1.pub" /home/anna/.ssh/authorized_keys
  if sshd -T | grep -q '^persourcepenalties '; then
    echo 'PerSourcePenalties no' >/etc/ssh/sshd_config.d/00-stand.conf
    systemctl reload ssh.service
  fi
  within 30 ask host.user.create '{"name": "alice", "home": {"root": "www", "name": "alice"}}'
  for name in bob carol; do
    account "$name"
  done
  for name in alice bob carol; do
    page_of "$name"
  done
  limits_of anna >"$KEPT/limits-of-anna"
}

page_of() { echo "$MARK $1" | install -m 0600 -o "$1" -g "$(id -g "$1")" /dev/stdin "$WWW/$1/index.html"; }

limits_of() { systemctl show -p MemoryMax -p TasksMax "user-$(id -u "$1").slice"; }

the_rules_are_there() {
  /usr/local/bin/keel panel setup ssh --keep-shell none
  within 60 ask hosting.access.look
  within 30 eval 'ask hosting.access.look | jq -e ".round"'
  same "$(problems)" ''
  same "$(ask hosting.access.look | jq -r '.server | "\(.rules) \(.listens | length > 0) \(.hostKeys | length > 0)"')" 'ours true true'
}

is_taken_in() {
  account dora
  page_of dora
  within 75 eval 'id -nG dora | grep -qw keel-panel-clients'
  same "$(seen dora)" ''
}

reads_and_writes() {
  echo mine >"$work/mine"
  printf '%s\n' "put $work/mine first" 'rename first second' "get second $work/back" 'mkdir folder' \
    'rename second folder/third' 'ls -l folder' 'rm folder/third' 'rmdir folder' "put $work/mine $WWW/alice/whole" | files 1 alice
  cmp "$work/mine" "$work/back"
  same "$(stat -c '%U %a' "$WWW/alice/whole")" 'alice 644'
  enters 1 alice
}

stays_inside() {
  local path
  echo secret | install -m 0644 /dev/stdin "$WWW/bob/secret"
  chmod o+x "$WWW/bob"
  runuser -u alice -- ln -s /etc/passwd "$WWW/alice/passwd"
  runuser -u alice -- ln -s "$WWW/bob/secret" "$WWW/alice/whole-path"
  runuser -u alice -- ln -s ../bob/secret "$WWW/alice/short-path"
  runuser -u alice -- cat "$WWW/alice/passwd" "$WWW/alice/whole-path" "$WWW/alice/short-path" >/dev/null
  for path in /etc/passwd ../../../etc/passwd ../../../../../../etc/passwd "$WWW/bob/secret" ../bob/secret \
    "$LIB/keys/alice" passwd whole-path short-path; do
    rm -f "$work/got"
    not eval "printf 'get %s %s\n' '$path' '$work/got' | files 1 alice 2>'$work/said'"
    cat "$work/said"
    grep -qiE 'not found|no such file' "$work/said"
    not test -e "$work/got"
  done
  same "$(printf 'ls -1 /\n' | files 1 alice | grep -v '^sftp>' | sed 's|.*/||' | paste -sd' ')" var
  for path in /own /var/own "$WWW/own"; do
    not eval "printf 'mkdir %s\n' '$path' | files 1 alice"
  done
}

the_administrator_may() {
  local kind
  runs_commands 1 anna
  for kind in port back any socket socket-back; do
    echo "$kind"
    reaches 1 anna "$kind"
  done
  is_lent_an_agent 1 anna
  shows_windows 1 anna
}

the_account_may_not() {
  local key=$1 name=$2 kind
  for kind in port back any socket socket-back; do
    echo "$kind"
    not reaches "$key" "$name" "$kind"
  done
  has_no_tunnel "$key" "$name"
}

has_files_alone() {
  not runs_commands 1 alice
  by 1 alice -tt >"$work/terminal" 2>&1 || true
  cat "$work/terminal"
  grep -q 'PTY allocation request failed' "$work/terminal"
  not scp -O "${OPTIONS[@]}" -i "$KEPT/key1" "$work/mine" alice@127.0.0.1:by-scp
  not test -e "$WWW/alice/by-scp"
  the_account_may_not 1 alice
}

the_own_keys_give_nothing() {
  local home=$WWW/alice before
  before=$(sha256sum "$LIB/keys/alice")
  install -d -m 0700 -o alice -g "$(id -g alice)" "$home/.ssh"
  install -m 0600 -o alice -g "$(id -g alice)" "$KEPT/key3.pub" "$home/.ssh/authorized_keys"
  is_kept_out 3 alice
  not runuser -u alice -- sh -c "cat '$home/.ssh/authorized_keys' >>'$LIB/keys/alice'"
  not runuser -u alice -- rm -f "$LIB/keys/alice"
  not runuser -u alice -- mv -f "$home/.ssh/authorized_keys" "$LIB/keys/alice"
  not runuser -u alice -- ls "$LIB/keys"
  not runuser -u bob -- cat "$LIB/keys/alice"
  same "$(sha256sum "$LIB/keys/alice")" "$before"
  is_kept_out 3 alice
  enters 1 alice
}

a_key_goes_with_its_session() {
  local old
  put alice false 1 2
  old=$(seen alice | jq -c '.fingerprint')
  uploads 1 alice
  put alice false 2
  is_cut alice
  is_kept_out 1 alice
  enters 2 alice
  not put_over "$old" alice false 1 2 2>"$work/said"
  grep -q '^host.error.conflict ' "$work/said"
  is_kept_out 1 alice
}

is_suspended() {
  put bob false 1
  enters 1 bob
  uploads 1 bob
  suspend bob
  is_cut bob
  is_kept_out 1 bob
  not is_mounted bob
  not test -e "$LIB/keys/bob"
  put bob false 1
  enters 1 bob
}

pressed() {
  printf '%s' "perl -e 'while (time < \$^T + $1) { my \$pid = fork; if (defined \$pid && !\$pid) { sleep 60; exit } select undef, undef, undef, 0.05 if !defined \$pid }'"
}

has_a_shell_with_limits() {
  local uid slice before most=0 now
  uid=$(id -u carol)
  slice=/sys/fs/cgroup/user.slice/user-$uid.slice
  ask host.user.modify '{"name": "carol", "shell": "/bin/bash"}'
  put carol true 1
  runs_commands 1 carol
  ssh "${OPTIONS[@]}" -i "$KEPT/key1" -tt carol@127.0.0.1 tty </dev/null | grep -q pts
  same "$(limits_of carol | paste -sd' ')" 'MemoryMax=1073741824 TasksMax=100'
  the_account_may_not 1 carol
  not is_lent_an_agent 1 carol
  not shows_windows 1 carol
  runs 1 carol 'sleep 77' &
  runs 1 carol "$(pressed 12)" >/dev/null 2>&1 &
  runs 1 carol "$(pressed 12)" >/dev/null 2>&1 &
  within 10 test -d "$slice"
  for _ in $(seq 80); do
    now=$(cat "$slice/pids.current")
    [ "$now" -le "$most" ] || most=$now
    sleep 0.1
  done
  same "the sessions have $most processes of $(cat "$slice/pids.max")" 'the sessions have 100 processes of 100'
  pkill -KILL -u carol perl
  within 20 runs_commands 1 carol
  before=$(awk '$1 == "oom_kill" { print $2 }' "$slice/memory.events")
  not runs 1 carol 'tail /dev/zero'
  [ "$(awk '$1 == "oom_kill" { print $2 }' "$slice/memory.events")" -gt "$before" ]
  same "$(cat "$slice/memory.max")" 1073741824
  runs_commands 1 anna
  same "$(limits_of anna | cmp - "$KEPT/limits-of-anna" && echo same)" same
  runs 1 carol 'sleep 78' &
  within 10 pgrep -u carol -f 'sleep 78'
  put carol false 1
  not pgrep -u carol -f 'sleep 7[78]'
  not test -e "/etc/systemd/system/user-$uid.slice.d"
  not runs_commands 1 carol
  enters 1 carol
  put carol true 1
  runs_commands 1 carol
}

is_deleted_with_everything() {
  local uid
  account erin
  page_of erin
  uid=$(id -u erin)
  put erin false 1
  enters 1 erin
  touch "$LINGER/erin"
  uploads 1 erin
  deletes erin
  within 15 not kill -0 "$(cat "$work/uploading")"
  not getent passwd erin
  is_gone erin "$uid"
  not test -e "$WWW/erin"
  account erin
  page_of erin
  same "$(id -u erin)" "$uid"
  put erin false 2
  is_kept_out 1 erin
  enters 2 erin
}

is_deleted_by_hand() {
  local uid
  uid=$(id -u erin)
  uploads 2 erin
  userdel -f erin
  not is_gone erin "$uid"
  within 75 is_gone erin "$uid"
  rm -rf "${WWW:?}/erin"
  account erin
  page_of erin
  same "$(id -u erin)" "$uid"
  put erin false 1
  userdel -f erin
  rm -rf "${WWW:?}/erin"
  account erin
  page_of erin
  same "$(id -u erin)" "$uid"
  within 75 eval 'id -nG erin | grep -qw keel-panel-clients'
  is_kept_out 1 erin
  put erin false 2
  is_kept_out 1 erin
  enters 2 erin
}

a_failed_deletion_keeps_to_its_root() {
  local root=$LIB/roots/erin
  mkdir "$root/other" "$root/strange"
  mount --bind "$WWW/bob" "$root/other"
  echo kept >"$root/strange/file"
  for _ in 1 2 3; do
    not deletes erin 2>"$work/said"
    cat "$work/said"
  done
  grep -qx "$MARK bob" "$WWW/bob/index.html"
  grep -qx "$MARK erin" "$WWW/erin/index.html"
  grep -qx kept "$root/strange/file"
  not is_mounted erin
  not grep -q '^restrict' "$LIB/keys/erin"
  is_kept_out 2 erin
  rm "$root/strange/file"
  deletes erin
  not test -e "$root"
  grep -qx "$MARK bob" "$WWW/bob/index.html"
  grep -qx "$MARK alice" "$WWW/alice/index.html"
}

goes_down() {
  put alice false 2
  enters 2 alice
  is_mounted alice
  systemctl disable --quiet "$AGENT"
}

is_empty_before_the_duty() {
  not systemctl is-active "$AGENT"
  not is_mounted alice
  not enters 2 alice
  same "$(printf 'ls -1\n' | files 2 alice | grep -v '^sftp>' || true)" ''
  not eval "printf 'put $KEPT/key2.pub early\n' | files 2 alice 2>'$work/said'"
  grep -q 'Permission denied' "$work/said"
  not grep -rqF "$MARK" "$LIB/roots"
}

works_after_the_duty() {
  systemctl enable --quiet --now "$AGENT"
  within 30 is_mounted alice
  enters 2 alice
  is_kept_out 1 alice
  runs_commands 1 carol
  same "$(limits_of carol | paste -sd' ')" 'MemoryMax=1073741824 TasksMax=100'
  not test -e "$WWW/alice/early"
}

is_removed_with_keel() {
  local name uids=()
  for name in alice bob carol; do
    uids+=("$(id -u "$name")")
  done
  uploads 2 alice left
  runs 1 carol 'sleep 79' &
  within 10 pgrep -u carol -f 'sleep 79'
  systemctl disable --quiet --now "$AGENT"
  # shellcheck disable=SC2016
  printf '%s\n' 'eval "$(sed "\$d" /deploy/uninstall.sh)"' 'set -Eeuo pipefail' remove_access >"$work/purge"
  bash "$work/purge"
  within 15 not kill -0 "$(cat "$work/uploading")"
  same "$(ls -d "$LIB" /etc/ssh/sshd_config.d/keel-panel-access.conf /etc/systemd/system/user-*.slice.d 2>/dev/null)" ''
  not grep -qF "$LIB" /proc/self/mountinfo
  not pgrep -u carol -f 'sleep 79'
  for name in "${uids[@]}"; do
    same "$(processes_of "$name")" ''
  done
  for name in alice bob carol; do
    grep -qx "$MARK $name" "$WWW/$name/index.html"
    not enters 1 "$name"
  done
  runs_commands 1 anna
}

ends() {
  if [ "$failed" -ne 0 ]; then
    exit 1
  fi
  exit "${1:-0}"
}

if [ -f "$KEPT/reboot" ]; then
  part 'after a reboot'
  check '23 before the duty the directory of an account is empty and nobody writes to it' is_empty_before_the_duty
  check '23 and with the duty the files are there again' works_after_the_duty
  part 'keel goes'
  check 'uninstall.sh --purge ends the sessions, takes the keys, the mounts and the limits, and no file of a site' is_removed_with_keel
  ends
fi

part 'the agent, its accounts and the rules'
prepares >"$work/prepared" 2>&1 || { tail -n 40 "$work/prepared"; exit 1; }
ssh-agent -D -a "$work/agent" >/dev/null &
[ -e "$TUN" ] || { mkdir -p "${TUN%/*}" && mknod "$TUN" c 10 200; }
serve
check 'the setup passes and the duty finds nothing wrong' the_rules_are_there
check 'an account made later is under the rules within a minute' is_taken_in
part 'an account without a shell'
check 'a key opens the files' put alice false 1
check '19 an account reads, writes and renames in its home' reads_and_writes
check '19 and no path and no link leads out of it' stays_inside
check '20 an administrator forwards what the accounts do not' the_administrator_may
check '20 an account without a shell has files alone' has_files_alone
check '21 a key in its own directory and its hand on the file of the keys give nothing' the_own_keys_give_nothing
check '22 a key that goes cuts the transfer, another one lets in again, and a list seen earlier does not bring it back' a_key_goes_with_its_session
check 'a suspension cuts the transfer and an opened account comes in again' is_suspended
part 'an account with a shell'
check '26 a shell forwards nothing and all its sessions share the limits, an administrator has none of them' has_a_shell_with_limits
part 'an account that goes'
check '24 a deletion takes everything, and the next account of the name and the number has no old key' is_deleted_with_everything
check '24 the same after userdel by hand' is_deleted_by_hand
check '25 a deletion that fails again and again erases nothing outside its directory' a_failed_deletion_keeps_to_its_root
check 'the server goes down with a mounted home' goes_down
touch "$KEPT/reboot"
ends "$REBOOT"
