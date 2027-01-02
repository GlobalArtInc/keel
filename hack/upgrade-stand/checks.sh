# shellcheck shell=bash
LISTS=(keel.account.list keel.principal.list hosting.user.list hosting.site.list hosting.certificate.list
  hosting.database.list hosting.database.user.list hosting.ftp.list hosting.backup.list
  hosting.backup.schedule.list dns.zone.list dns.record.list)

page_is() {
  local want=$1 got
  shift
  got=$(curl -sS -m 30 "$@" 2>&1) || true
  printf 'curl %s: %s\n' "$*" "$got"
  [ "$got" = "$want" ]
}
serves_plain() {
  page_is "$STATIC_PAGE" --cacert work/static.crt --resolve static.test:443:127.0.0.1 https://static.test/
}
serves_app() { page_is "$APP_PAGE" -H "Host: $1" http://127.0.0.1/index.php; }
serves_both_names() { eventually 180 serves_app app.test && eventually 60 serves_app www.app.test; }
status_of() {
  curl -s -m 30 -o /dev/null -w '%{http_code} %{redirect_url}' -H "Host: $1" "http://127.0.0.1$2" || true
}
site_answers() {
  local got
  got=$(status_of "$1" /)
  printf 'http://%s/ answers %s\n' "$1" "$got"
  [ "${got%% *}" = "$2" ]
}
forwards() {
  local got
  got=$(status_of go.test /some/page)
  printf 'http://go.test/some/page answers %s\n' "$got"
  [ "$got" = "301 $FORWARD_TO/some/page" ]
}
mariadb_keeps() {
  local got
  got=$(as_db_user 'SELECT v FROM kept' 2>&1) || true
  printf 'mariadb says: %s\n' "$got"
  [ "$got" = "$KEPT" ]
}
postgresql_keeps() {
  local got
  got=$(as_pg_user 'SELECT v FROM kept' 2>&1) || true
  printf 'psql says: %s\n' "$got"
  [ "$got" = "$KEPT" ]
}
ftp_serves() {
  page_is "$STATIC_PAGE" --user "$1:${PASSWORD[$1]}" ftp://127.0.0.1/index.html
}
ftp_refuses() {
  local code=0
  curl -s -m 30 -o /dev/null --user "$1:${PASSWORD[$1]}" ftp://127.0.0.1/ || code=$?
  printf 'curl over FTP as %s ends with %s, 67 means the login is refused\n' "$1" "$code"
  [ "$code" = 67 ]
}
answers_dns() {
  local want=$1 got
  shift
  got=$(dig +short +time=5 @127.0.0.1 "$@") || true
  printf 'dig %s: %s\n' "$*" "$got"
  [ "$got" = "$want" ]
}
zone_answers() {
  answers_dns "$RECORD_A" "www.$ZONE" A && answers_dns "\"$RECORD_TXT\"" "note.$ZONE" TXT
}

all_sign_in() {
  local login
  for login in "$ADMIN" "$RESELLER" "$CLIENT"; do
    signs_in "$login" work/again.jar || return 1
  done
}
sessions_of() {
  printf '{}' | curl -sS -m 30 --cacert "$CERT" "$@" -H 'Content-Type: application/json' \
    --data-binary @- "$PANEL/api/v1/call/auth.session.list"
}
token_of() { awk -F'\t' '$6 ~ /keel_session$/ { print $7 }' "work/$1.jar" | tail -n 1; }
session_of() {
  local answer
  answer=$(sessions_of -b "work/$1.jar") || true
  printf 'auth.session.list in the session of %s: %s\n' "$1" "$answer"
  jq -e --arg login "$1" '.ok == true and .meta.principal.login == $login' <<<"$answer"
}
sessions_live() { session_of "$ADMIN" && session_of "$RESELLER" && session_of "$CLIENT"; }
answers_under_the_new_name() {
  local login got told=
  for login in "$ADMIN" "$RESELLER" "$CLIENT"; do
    got=$(sessions_of -H "Cookie: $CURRENT_COOKIE=$(token_of "$login")" | jq -r '.ok') || true
    told="$told $login=${got:-nothing}"
  done
  printf 'auth.session.list answers ok:%s' "$told"
}

refused_over_http() {
  printf '%s\n' "$1"
  jq -e '.ok == false' <<<"$1"
}
suspended_is_shut_out() {
  local answer
  answer=$(jq -cn --arg login "$GONE" --arg password "${PASSWORD[$GONE]}" '{$login, $password}' \
    | calls work/refused.jar auth.login) || true
  refused_over_http "$answer" || return 1
  answer=$(sessions_of -b "work/$GONE.jar") || true
  refused_over_http "$answer" || return 1
  answer=$(sessions_of -H "Cookie: $CURRENT_COOKIE=$(token_of "$GONE")") || true
  refused_over_http "$answer"
}
says_of_the_suspended() {
  local answer
  answer=$(jq -cn --arg login "$GONE" --arg password "${PASSWORD[$GONE]}" '{$login, $password}' \
    | calls work/refused.jar auth.login | jq -r '.ok') || true
  note "$1" "sign-in of the suspended client on keel $2" "auth.login answers ok: ${answer:-nothing}"
}

rows() {
  local answer
  if [ "$1" = dns.record.list ]; then
    answer=$(ctl "$1" pageSize=100 "scope={\"zone_id\":\"${ID[zone]}\"}") || return 1
  else
    answer=$(ctl "$1" pageSize=100) || return 1
  fi
  jq -e '.data.data' <<<"$answer"
}

same_rows() {
  rows "$1" >work/now.json || return 1
  jq -n --arg list "$1" --slurpfile before "work/before/$1.json" --slurpfile after work/now.json '
    def steady: del(.updatedAt, .lastLoginAt, .lastSeenAt, .nextAt, .serial);
    ($after[0] | map({key: .id, value: .}) | from_entries) as $now
    | [ $before[0][] | . as $old | ($now[$old.id] // {}) as $new
        | { list: $list, id: $old.id, was: ($old | steady),
            is: ($new | with_entries(select(.key as $key | $old | has($key))) | steady) }
        | select(.was != .is) ]
      + [ $after[0][] | select(.id as $id | $before[0] | any(.id == $id) | not) | { list: $list, added: . } ]
  ' >work/difference.json || return 1
  cat work/difference.json
  jq -e 'length == 0' work/difference.json >/dev/null
}
all_rows_are_as_before() {
  local list status=0
  for list in "${LISTS[@]}"; do
    same_rows "$list" || status=1
  done
  return "$status"
}

open_problems() {
  ctl notify.problem.list pageSize=100 \
    | jq -e '[.data.data[] | select(.clearedAt == null) | [.key, .subject]] | sort'
}
failing_checks_of_doctor() {
  local told
  told=$(as_keel doctor 2>&1) || true
  printf '%s\n' "$told" >work/doctor.log
  grep -q '^ok ' work/doctor.log && awk '$1 == "fail" { print $2 }' work/doctor.log | sort
}
failed_units() { systemctl list-units --state=failed --plain --no-legend | awk '{ print $1 }' | sort; }

counts() {
  local got
  got=$(jq length "work/before/$1.json") || return 1
  printf '%s has %s rows, at least %s are expected\n' "$1" "$got" "$2"
  [ "$got" -ge "$2" ]
}
remembers() {
  local list
  mkdir -p work/before
  for list in "${LISTS[@]}"; do
    rows "$list" >"work/before/$list.json" || return 1
  done
  counts keel.account.list 4 && counts keel.principal.list 4 && counts hosting.user.list 2 \
    && counts hosting.site.list 4 && counts hosting.certificate.list 1 && counts hosting.database.list 1 \
    && counts hosting.database.user.list 1 && counts hosting.ftp.list 2 && counts hosting.backup.list 1 \
    && counts hosting.backup.schedule.list 1 && counts dns.zone.list 1 && counts dns.record.list 2 \
    && open_problems >work/problems.before && failing_checks_of_doctor >work/doctor.before \
    && failed_units >work/units.before
}

task_ends_well() {
  local told
  told=$(ctl task.get "id=$1") || true
  printf 'task.get: %s\n' "$told"
  jq -e '.data.state == "done"' <<<"$told"
}
restores_the_site() {
  local answer task
  writes shop "${ID[root:static.test]}/index.html" 'spoiled after the backup' \
    && as_db_user "UPDATE kept SET v = 'spoiled after the backup'" || return 1
  answer=$(ctl hosting.backup.restore "id=${ID[backup]}") || true
  printf 'hosting.backup.restore: %s\n' "$answer"
  task=$(jq -er '.data.task.id' <<<"$answer") || return 1
  eventually 300 task_ends_well "$task" && eventually 60 serves_plain && eventually 60 mariadb_keeps
}

proves() {
  local phase=$1 version=$2
  prove "${phase}1" "the panel answers as keel $version" eventually 60 panel_says "$version"
  prove "${phase}2" "the administrator, the reseller and the client sign in with their passwords" all_sign_in
  prove "${phase}3" "the sessions opened before the update work" sessions_live
  if [ "$phase" = U ]; then
    note "${phase}3" "the same sessions under the cookie $CURRENT_COOKIE" "$(answers_under_the_new_name)"
  fi
  if [ "$phase" = U ]; then
    prove "${phase}4" "the suspended client neither signs in nor goes on in its session" suspended_is_shut_out
  else
    says_of_the_suspended "${phase}4" "$version"
  fi
  if [ "$phase" != B ]; then
    prove "${phase}5" "every account, user, site, certificate, database, FTP account, backup and zone is as it was" \
      eventually 180 all_rows_are_as_before
  fi
  prove "${phase}6" "the plain site serves its page with its certificate" eventually 180 serves_plain
  note "${phase}6" "the same site over http" "$(status_of static.test /)"
  prove "${phase}7" "the PHP site and its alias serve their page" serves_both_names
  prove "${phase}8" "the forwarding site forwards" eventually 120 forwards
  prove "${phase}9" "the site of the suspended client answers 403" eventually 60 site_answers gone.test 403
  prove "${phase}10" "MariaDB lets its user in with the old password and has the data" mariadb_keeps
  prove "${phase}11" "PostgreSQL lets its role in with the old password and has the data" postgresql_keeps
  prove "${phase}12" "FTP lets the client in" eventually 60 ftp_serves "$FTP_CLIENT"
  prove "${phase}13" "FTP refuses the suspended client" ftp_refuses "$FTP_GONE"
  prove "${phase}14" "the zone answers" eventually 60 zone_answers
  prove "${phase}15" "the backup of the plain site brings its page and its database back" restores_the_site
}

journal_is_quiet() {
  local found
  found=$({
    journalctl "${UNITS[@]}" --since "@$1" --no-pager -o short-iso -p err
    journalctl "${UNITS[@]}" --since "@$1" --no-pager -o short-iso \
      | sed 's/\x1b\[[0-9;]*m//g' | grep -E ' ERROR |"level":"ERROR"|panicked at'
  } | grep -v '^-- ' | sort -u) || true
  printf '%s\n' "$found"
  [ -z "$found" ]
}
has_no_new_units_failed() {
  local new
  new=$(comm -13 work/units.before <(failed_units))
  printf 'failed units that were not there before: %s\n' "$new"
  [ -z "$new" ]
}
has_no_new_problems() {
  local now
  now=$(open_problems) || return 1
  jq -n --argjson now "$now" --slurpfile before work/problems.before '$now - $before[0]' >work/new.json || return 1
  cat work/new.json
  jq -e 'length == 0' work/new.json >/dev/null
}
doctor_finds_nothing_new() {
  local now new
  now=$(failing_checks_of_doctor) || return 1
  new=$(comm -13 work/doctor.before <(printf '%s\n' "$now" | sed '/^$/d'))
  if [ "$1" = R ]; then
    new=$(sed '/^migrations$/d' <<<"$new")
  fi
  cat work/doctor.log
  [ -z "$new" ]
}
says_of_the_migrations() {
  local line
  line=$(grep '^fail  migrations' work/doctor.log | head -c 200) || true
  note "$1" "keel doctor of keel $STABLE about the migrations of keel $AFTER" "${line:-nothing}"
}

stays_quiet() {
  local phase=$1 mark=$2
  while [ "$(($(date +%s) - mark))" -lt 180 ]; do
    sleep 5
  done
  prove "${phase}16" "the journal of keel has no error since the switch" journal_is_quiet "$mark"
  prove "${phase}17" "no unit has failed since" has_no_new_units_failed
  prove "${phase}18" "the home page names no new problem" has_no_new_problems
  if [ "$phase" = R ]; then
    prove "${phase}19" "keel doctor fails nothing new beside the migrations it does not carry" \
      doctor_finds_nothing_new "$phase"
    says_of_the_migrations "${phase}19"
  else
    prove "${phase}19" "keel doctor fails nothing that it did not fail before" doctor_finds_nothing_new "$phase"
  fi
}
