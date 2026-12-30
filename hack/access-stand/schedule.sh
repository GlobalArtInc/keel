#!/usr/bin/env bash
set -euo pipefail

REBOOT=75
POWER_CUT=76
SOCKET=/run/keel/agent.sock
AGENT=keel-privileged.service
LIB=/var/lib/keel-schedule
CGROUP=/sys/fs/cgroup/keel.slice/keel-panel.slice
KEPT=/var/lib/keel-stand
WORD=hunter2-of-the-stand
DOOR=127.0.0.1:8099
QUEUE=(q0 q1 q2 q3 q4 q5 q6 q7 q8 q9)
work=$(mktemp -d)
failed=0

leave() {
  if [ -f "$work/door" ]; then
    kill "$(cat "$work/door")" 2>/dev/null || true
  fi
}
trap leave EXIT

part() { printf '== %s %s\n' "$(date -u +%T)" "$*"; }

check() {
  local what=$1 code
  shift
  set +e
  (set -e; "$@") >"$work/check" 2>&1
  code=$?
  set -e
  if [ "$code" -eq 0 ]; then
    printf 'ok: %s\n' "$what"
  else
    printf 'FAIL: %s\n' "$what"
    tail -n 20 "$work/check"
    failed=1
  fi
}

not() { ! "$@"; }

same() {
  [ "$1" = "$2" ] || { printf 'there is %s and not %s\n' "$1" "$2"; return 1; }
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

agent_answers() {
  local deadline=$((SECONDS + 60))
  until ask hosting.schedule.look >/dev/null 2>&1; do
    [ "$SECONDS" -lt "$deadline" ] || { echo "the agent does not answer"; return 1; }
    sleep 0.5
  done
}

account() { ask host.user.create "{\"name\": \"$1\", \"home\": {\"root\": \"www\", \"name\": \"$1\"}}" >/dev/null; }

new_id() {
  local number
  number=$(($(cat "$KEPT/number") + 1))
  echo "$number" >"$KEPT/number"
  printf -v id '01J9Q3W6B1R8N5X2K4T7M%05d' "$number"
}

task() {
  local kind=$1 command=$2 schedule=${3:-} seconds=${4:-600} enabled=true
  [ -n "$schedule" ] || { enabled=false schedule='0 0 1 1 *'; }
  jq -cn --arg id "$id" --argjson enabled "$enabled" --arg kind "$kind" --arg command "$command" \
    --arg schedule "$schedule" --argjson seconds "$seconds" \
    '{id: $id, enabled: $enabled, kind: $kind, command: $command, schedule: $schedule, timezone: "UTC", runSeconds: $seconds}'
}

seen() { ask hosting.schedule.look | jq -c --arg name "$1" '.accounts[] | select(.account == $name)'; }

put() {
  local name=$1 closed=$2 over
  over=$(seen "$name" | jq -c '.fingerprint')
  jq -cs --arg name "$name" --argjson closed "$closed" --argjson over "${over:-null}" \
    '{account: $name, over: $over, closed: $closed, tasks: .}' "$work/$name" >"$work/put"
  ask hosting.schedule.put "$(cat "$work/put")" >/dev/null
}

with() {
  local name=$1
  shift
  task "$@" >>"$work/$name"
  put "$name" false
}

run_now() { ask hosting.schedule.run "{\"account\": \"$1\", \"task\": \"$2\"}" | jq -r '.run'; }

ended() {
  local deadline=$((SECONDS + $2))
  while :; do
    ask hosting.schedule.take '{"series": null, "after": 0}' >"$work/taken"
    jq -ce --arg run "$1" '.runs[] | select(.run == $run)' "$work/taken" >"$work/row" && return
    [ "$SECONDS" -lt "$deadline" ] || { echo "the run $1 does not end"; return 1; }
    sleep 1
  done
}

said() { jq -j '.output' "$work/row"; }

field() { jq -r --arg field "$1" '.[$field] // "-"' "$work/row"; }

ends_as() {
  local name=$1 what=$2 seconds=$3
  ended "$(run_now "$name" "$id")" "$seconds"
  same "$(field outcome) $(field exitCode)" "$what" || { cat "$work/row"; return 1; }
}

units() { systemctl list-units --plain --no-legend --no-pager 'keel-job-panel-*.service' "$@"; }

starts() {
  local deadline=$((SECONDS + 20))
  until systemctl is-active --quiet "keel-job-panel-${1,,}.service"; do
    [ "$SECONDS" -lt "$deadline" ] || { echo "the run $1 does not start"; return 1; }
    sleep 0.2
  done
}

until_the_minute() {
  local second
  second=$(date -u +%-S)
  [ "$second" -lt "$1" ] || sleep $((62 - second))
}

minute_in() { date -u -d "+$1 minutes" '+%-M %-H * * *'; }

serve() {
  # shellcheck disable=SC2016
  perl -MIO::Socket::INET -e '
    my ($door, $heard) = @ARGV;
    my $server = IO::Socket::INET->new(Listen => 5, LocalAddr => $door, ReuseAddr => 1) or die "$!\n";
    open my $log, ">>", $heard or die "$!\n";
    $log->autoflush(1);
    while (my $client = $server->accept) {
      my $asked = readline $client;
      while (my $line = readline $client) { last if $line =~ /^\r?$/ }
      print $log $asked;
      if ($asked =~ /missing/) { print $client "HTTP/1.0 404 Not Found\r\n\r\nnobody is here\n" }
      elsif ($asked =~ /away/) { print $client "HTTP/1.0 302 Found\r\nLocation: file:///etc/passwd\r\n\r\n" }
      elsif ($asked =~ /near/) { print $client "HTTP/1.0 302 Found\r\nLocation: /page\r\n\r\n" }
      else { print $client "HTTP/1.0 200 OK\r\n\r\nwelcome\n" }
      close $client;
    }' "$DOOR" "$work/heard" &
  echo $! >"$work/door"
}

prepares() {
  useradd --system --user-group --shell /usr/sbin/nologin keel
  mkdir -p /opt/keel/bin /etc/keel /var/www "$KEPT"
  echo 0 >"$KEPT/number"
  ln -s /usr/local/bin/keel /opt/keel/bin/current
  cp /deploy/agent.yaml /etc/keel/agent.yaml
  cp "/deploy/systemd/$AGENT" /etc/systemd/system/
  systemctl daemon-reload
  systemctl enable --quiet --now "$AGENT"
  agent_answers
  local name
  for name in alice bob carol dave erin "${QUEUE[@]}"; do
    account "$name"
  done
}

is_the_account() {
  # shellcheck disable=SC2016
  local command='printf "%s\n" "$(id -un)" "$(id -gn)" "$PWD" "$HOME" "$USER" "$LOGNAME" "$SHELL" "$PATH" "$LANG" "$(umask)"'
  new_id
  with alice command "$command"
  ends_as alice 'done -' 30
  same "$(said | paste -sd' ')" "alice $(id -gn alice) /var/www/alice /var/www/alice alice alice /bin/sh /usr/local/bin:/usr/bin:/bin C.UTF-8 0022"
  same "$(getent passwd alice | cut -d: -f7)" /usr/sbin/nologin
}

sends_a_letter() {
  new_id
  with alice command "printf 'Subject: stand\\n\\nhi\\n' | /usr/sbin/sendmail someone@example.net"
  ends_as alice 'done -' 30
  postqueue -j | jq -e 'select(.sender | startswith("alice@")) | .recipients[] | select(.address == "someone@example.net")'
}

sees_nobody() {
  local run listed
  new_id
  with alice command ": $WORD; ls /var/www/bob; ps -e -o user= | sort -u; sleep 6"
  run=$(run_now alice "$id")
  starts "$run"
  {
    ps axwwe
    systemctl show 'keel-job-panel-*'
    systemctl cat 'keel-job-panel-*'
    journalctl --no-pager
  } >"$work/listed"
  grep -q "keel-job-panel-${run,,}" "$work/listed"
  listed=$(grep -c "$WORD" "$work/listed") || true
  same "$listed" 0
  ended "$run" 30
  same "$(said | tail -n 1)" alice
  said | grep -q 'Permission denied'
}

opens_an_address() {
  serve
  new_id
  with carol address "http://$DOOR/page?key=$WORD&x=[1-3]"
  ends_as carol 'done -' 30
  same "$(said)" welcome
  same "$(tr -d '\r' <"$work/heard")" "GET /page?key=$WORD&x=[1-3] HTTP/1.1"
  new_id
  with carol address "http://$DOOR/missing"
  ends_as carol 'failed 22' 30
  said | grep -q 'nobody is here'
  new_id
  with carol address "http://$DOOR/near"
  ends_as carol 'done -' 30
  new_id
  with carol address "http://$DOOR/away"
  ends_as carol 'failed 1' 30
  not grep -q root: "$work/row"
}

keeps_its_memory() {
  new_id
  with alice command 'exec tail /dev/zero'
  ends_as alice 'memory -' 60
}

flood() {
  printf '%s' "perl -e 'while (time < \$^T + $1) { my \$pid = fork; if (defined \$pid && !\$pid) { sleep 120; exit } select undef, undef, undef, 0.05 if !defined \$pid }'"
}

keeps_its_processes() {
  local slice first second most=0 now run
  slice=$CGROUP/keel-panel-$(id -u alice).slice
  new_id
  with alice command "$(flood 25)"
  first=$(run_now alice "$id")
  new_id
  with alice command "$(flood 25)"
  second=$(run_now alice "$id")
  starts "$first"
  starts "$second"
  new_id
  with bob command 'echo fine'
  ends_as bob 'done -' 20
  same "$(units --state=active | wc -l)" 2
  for _ in $(seq 20); do
    now=$(cat "$slice/pids.current")
    [ "$now" -le "$most" ] || most=$now
    sleep 0.1
  done
  same "the account has $most processes of $(cat "$slice/pids.max")" 'the account has 100 processes of 100'
  for run in "$first" "$second"; do
    ended "$run" 60
    same "$(field outcome)" 'done'
  done
}

ends_what_it_left() {
  new_id
  with bob command 'nohup sleep 4321 >/dev/null 2>&1 & sleep 4321' '' 5
  ends_as bob 'time -' 40
  not pgrep -f 'sleep 4321'
}

prints_without_end() {
  logger -t stand 'the journal of the server is here'
  new_id
  with dave command 'head -c 1G /dev/zero | tr "\0" x | fold -w 199'
  ends_as dave 'done -' 400
  same "$(field outputCut)" true
  [ "$(said | wc -c)" -le $((16 * 1024)) ]
  [ "$(said | wc -c)" -gt 1024 ]
  journalctl -t stand --no-pager | grep -q 'the journal of the server is here'
  same "$(journalctl --no-pager | grep -c xxxxxxxxxx || true)" 0
}

shows_its_last_line() {
  new_id
  with dave command 'seq 8000; echo "the last line of 8001"; exit 3'
  ends_as dave 'failed 3' 60
  same "$(field outputCut)" true
  same "$(said | tail -n 2 | paste -sd' ')" '8000 the last line of 8001'
}

is_suspended_and_opened() {
  local run
  new_id
  with dave command 'sleep 4322'
  run=$(run_now dave "$id")
  starts "$run"
  put dave true
  ended "$run" 30
  same "$(field outcome) $(field reason)" 'stopped suspended'
  not pgrep -u dave
  not run_now dave "$id"
  put dave false
  new_id
  with dave command 'true'
  ends_as dave 'done -' 30
}

leaves_nothing() {
  local uid run
  uid=$(id -u erin)
  new_id
  with erin command 'nohup sleep 4323 & trap "" TERM; sleep 4323; sleep 4323'
  run=$(run_now erin "$id")
  starts "$run"
  ask host.user.delete '{"name": "erin", "remove_home": true}'
  not getent passwd erin
  not pgrep -f 'sleep 4323'
  same "$(find "$LIB" -name '*erin*' | wc -l)" 0
  not grep -rq erin "$LIB"
  same "$(units | grep -c "${run,,}" || true)" 0
  not test -d "$CGROUP/keel-panel-$uid.slice"
  account erin
  same "$(id -u erin)" "$uid"
  new_id
  : >"$work/erin"
  with erin command 'id -un'
  ends_as erin 'done -' 30
}

ends_beside_a_full_run() {
  local slice first second
  sed -i 's/account_memory_mb: 1024, account_tasks: 100/account_memory_mb: 512, account_tasks: 64/' /etc/keel/agent.yaml
  grep -q 'account_tasks: 64' /etc/keel/agent.yaml
  systemctl restart "$AGENT"
  agent_answers
  slice=$CGROUP/keel-panel-$(id -u alice).slice
  new_id
  with alice command "$(flood 40)"
  first=$(run_now alice "$id")
  starts "$first"
  new_id
  with alice command 'sleep 3; exit 3'
  second=$(run_now alice "$id")
  ended "$second" 30
  same "$(cat "$slice/pids.current") $(cat "$slice/pids.max")" '64 72'
  same "$(field outcome) $(field exitCode)" 'failed 3'
  ended "$first" 90
  same "$(field outcome)" 'done'
  new_id
  with alice command "perl -e 'vec(my \$held, 490 << 20, 8) = 1; sleep 30'"
  first=$(run_now alice "$id")
  starts "$first"
  new_id
  with alice command 'sleep 3; exit 3'
  second=$(run_now alice "$id")
  ended "$second" 30
  echo "the account holds $(($(cat "$slice/memory.current") >> 20)) MB of $(($(cat "$slice/memory.max") >> 20))"
  [ "$(($(cat "$slice/memory.current") >> 20))" -ge 490 ]
  same "$(field outcome) $(field exitCode)" 'failed 3'
  ended "$first" 90
  same "$(field outcome)" 'done'
  cp /deploy/agent.yaml /etc/keel/agent.yaml
  systemctl restart "$AGENT"
  agent_answers
}

plan_the_queue() {
  local name when
  until_the_minute 30
  when=$(minute_in 2)
  for name in "${QUEUE[@]}"; do
    : >"$work/$name"
    for _ in $(seq 30); do
      new_id
      task command 'sleep 1' "$when" >>"$work/$name"
    done
    put "$name" false
  done
  new_id
  with bob command 'sleep 170' '* * * * *'
  echo "$id" >"$KEPT/minutely"
}

take_all() {
  local after=0 series=null more=true
  : >>"$KEPT/rows"
  if [ -f "$KEPT/after" ]; then
    read -r series after <"$KEPT/after"
  fi
  while [ "$more" = true ]; do
    ask hosting.schedule.take "{\"series\": $series, \"after\": $after}" >"$work/taken"
    jq -c '.runs[]' "$work/taken" >>"$KEPT/rows"
    series=$(jq -c '.series' "$work/taken")
    after=$(jq --argjson after "$after" '[.runs[].number, $after] | max' "$work/taken")
    more=$(jq '.more' "$work/taken")
    echo "$series $after" >"$KEPT/after"
  done
}

rows_of() { jq -c --arg task "$1" 'select(.task == $task)' "$KEPT/rows"; }

goes_through_the_queue() {
  local most=0 now deadline=$((SECONDS + 900)) at_once left
  at_once=$(ask hosting.schedule.look | jq '.round.atOnce')
  while :; do
    now=$(units --state=active | wc -l)
    [ "$now" -le "$most" ] || most=$now
    left=$(ask hosting.schedule.look | jq '[.accounts[] | select(.account | startswith("q")) | .tasks[] | .run // empty] | length')
    if [ "$(find "$LIB/results" -name '*.q?.*' | wc -l)" -ge 300 ] && [ "$left" = 0 ]; then
      break
    fi
    [ "$SECONDS" -lt "$deadline" ] || { echo 'the queue does not empty'; return 1; }
    sleep 0.3
  done
  echo "at once at most $most of $at_once"
  [ "$most" -le "$at_once" ] && [ "$most" -ge 2 ]
}

everything_of_the_queue_ran_in_time() {
  take_all
  jq -s '[.[] | select(.account | startswith("q"))]' "$KEPT/rows" >"$work/queue"
  same "$(jq '[.[] | select(.outcome == "done")] | length' "$work/queue")" 300
  same "$(jq 'length' "$work/queue")" 300
  jq -r '[.[] | (.startedAt[:19] + "Z" | fromdate) - (.plannedAt[:19] + "Z" | fromdate)] | "the last one of 300 waited \(max) seconds"' "$work/queue" | tee "$KEPT/waited"
  jq -e '[.[] | (.startedAt[:19] + "Z" | fromdate) - (.plannedAt[:19] + "Z" | fromdate)] | max < 600' "$work/queue"
}

is_not_doubled() {
  local task deadline=$((SECONDS + 260))
  task=$(cat "$KEPT/minutely")
  until take_all && [ -n "$(rows_of "$task")" ]; do
    [ "$SECONDS" -lt "$deadline" ] || { echo 'the long run does not end'; return 1; }
    sleep 1
  done
  rows_of "$task"
  same "$(rows_of "$task" | jq -sr '.[0] | "\(.outcome) \(.overlapped)"')" 'done 2'
  same "$(rows_of "$task" | jq -sr '[.[].plannedAt] | length - (unique | length)')" 0
  : >"$work/bob"
  put bob false
}

is_caught_up_once() {
  local long minutely
  new_id
  long=$id
  with carol command 'sleep 40; echo to the end' "$(minute_in 1)"
  is_going carol "$long"
  new_id
  minutely=$id
  with carol command 'true' '* * * * *'
  same "$(($(date -u +%-S) < 35))" 1
  systemctl stop "$AGENT"
  sleep 185
  systemctl start "$AGENT"
  agent_answers
  sleep 12
  take_all
  rows_of "$long"
  rows_of "$minutely"
  same "$(rows_of "$long" | jq -r '"\(.outcome) \(.output)"')" 'done to the end'
  same "$(rows_of "$minutely" | jq -sr '.[0] | "\(.outcome) \(.reason) \(.times)"')" 'skipped missed 2'
  same "$(rows_of "$minutely" | jq -sr '[.[1:][] | .outcome] | unique | join(" ")')" 'done'
  same "$(rows_of "$minutely" | jq -sr '[.[].plannedAt] | length - (unique | length)')" 0
  : >"$work/carol"
  put carol false
}

nothing_came_twice() {
  same "$(jq -r '.run' "$KEPT/rows" | sort | uniq -d | wc -l)" 0
  same "$(jq -s '[.[].number] == ([.[].number] | sort | unique)' "$KEPT/rows")" true
}

is_going() {
  local deadline=$((SECONDS + 90))
  until [ "$(seen "$1" | jq -r --arg id "$2" '.tasks[] | select(.id == $id) | .run.state')" = going ]; do
    [ "$SECONDS" -lt "$deadline" ] || { echo "the task $2 does not go"; return 1; }
    sleep 0.5
  done
}

goes_down() {
  local how=$1
  new_id
  with alice command 'sleep 600' "$(minute_in 1)"
  echo "$id" >"$KEPT/$how"
  is_going alice "$id"
  seen alice | jq -r '.fingerprint' >"$KEPT/fingerprint"
}

came_back() {
  local how=$1 task deadline=$((SECONDS + 60))
  task=$(cat "$KEPT/$how")
  agent_answers
  same "$(seen alice | jq -r '.fingerprint')" "$(cat "$KEPT/fingerprint")"
  until take_all && [ -n "$(rows_of "$task")" ]; do
    [ "$SECONDS" -lt "$deadline" ] || { echo 'the run that was cut has no end'; return 1; }
    sleep 1
  done
  sleep 11
  take_all
  rows_of "$task"
  same "$(rows_of "$task" | jq -r '.outcome')" interrupted
  seen alice | jq -e --arg id "$task" '.tasks[] | select(.id == $id) | .run == null and (.next != null)'
  same "$(units | wc -l)" 0
}

ends() {
  if [ "$failed" -ne 0 ]; then
    exit 1
  fi
  if [ -n "${1:-}" ]; then
    cp "$work/alice" "$KEPT/"
    exit "$1"
  fi
}

if [ -f "$KEPT/power-cut" ]; then
  cp "$KEPT/alice" "$work/"
  part 'after a power cut'
  check 'the list is there, and the run that was cut is interrupted and not repeated' came_back power-cut
  check 'no result came twice in the whole time' nothing_came_twice
  ends
  exit
fi
if [ -f "$KEPT/reboot" ]; then
  cp "$KEPT/alice" "$work/"
  part 'after a reboot'
  check 'the list is there, and the run that was cut is interrupted and not repeated' came_back reboot
  check 'a run goes when the power is cut' goes_down power-cut
  ends "$POWER_CUT"
fi

part 'the agent and its accounts'
prepares
part 'one run'
check 'a run is the account in its home, without a shell of its own' is_the_account
check 'a run opens an address, keeps to the web and shows what it answered' opens_an_address
check 'a letter of a run reaches the queue of postfix' sends_a_letter
check 'a run sees no home and no process of another, and its command is in no list' sees_nobody
check 'a run ends at its time limit with what it left in the background' ends_what_it_left
check 'a run keeps to its memory' keeps_its_memory
check 'an account keeps to its processes, and its neighbour works' keeps_its_processes
check 'a run beside one that holds 64 processes of its account, and beside one that holds 490 MB, ends with its own exit code' ends_beside_a_full_run
check 'a run that prints without end leaves the journal of the server alone' prints_without_end
check 'a run that prints 8000 lines and fails shows its last one' shows_its_last_line
part 'the account'
check 'a suspension ends what runs, and an opened account runs again' is_suspended_and_opened
check 'an account whose run ignores TERM is deleted at once, leaves no list, no unit and no process, and the next one starts afresh' leaves_nothing
part 'the queue'
check 'three hundred tasks for one minute are planned' plan_the_queue
check 'no more runs at once than the class allows' goes_through_the_queue
check 'every one of them ran and none waited for ten minutes' everything_of_the_queue_ran_in_time
cat "$KEPT/waited" 2>/dev/null || true
check 'a run of three minutes is not doubled, and what it missed is counted' is_not_doubled
part 'the agent is away for three minutes'
check 'the run that goes ends, and the last time missed runs once' is_caught_up_once
check 'nothing came twice after the panel was away' nothing_came_twice
check 'a run goes when the server goes down' goes_down reboot
ends "$REBOOT"
