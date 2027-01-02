#!/usr/bin/env bash
# shellcheck disable=SC2016
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: inside.sh <old|restore|whole|killed>

Runs inside a throwaway Debian 13 machine as root. bin/ beside it holds the keel binary and
the deploy directory, stand.env the passwords of this run; run.sh puts them there.

old: installs the panel, makes the customers, their limits, sites, databases, FTP account,
schedule and certificate, backs the sites and the panel up into the storage and writes what
must come back into facts/.

restore: installs the panel on a clean machine, brings the panel back with keel backup fetch
and keel restore, and does what the operator guide asks for before the sites.

whole: presses the restore of all sites and checks by content what came back.

killed: presses it, kills the panel while the big site unpacks and checks how the task ends.
EOF
}

phase=${1:-}
case "$phase" in
  old|restore|whole|killed) ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs facts
export STAND_LOG=$PWD/out/logs/$phase.log
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
# shellcheck disable=SC1091
. ./stand.env
export DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8

STAND=$PWD
FACTS=$STAND/facts
KEEL=/opt/keel/bin/current
PANEL=https://127.0.0.1:1500
STORAGE=http://10.0.2.2:9000
PG_PORT=5433
PG_SOCKET=/run/keel-panel-pg
PG_OWNER=keel-panel-pg
SITES=(shop.test blog.test)
TASK=
TASK_STATE=
ANSWER=

must() {
  local number=$1 what=$2
  shift 2
  if "$@" >>"$STAND_LOG" 2>&1; then
    ok "$number" "$what" "done"
  else
    fail "$number" "$what" "not done: $(tail -n 3 "$STAND_LOG" | tr '\n|' '  ' | cut -c1-400)"
    return 1
  fi
}

same() {
  local number=$1 what=$2 was=$3 now=$4
  if [ -s "$was" ] && cmp -s "$was" "$now"; then
    ok "$number" "$what" "the same as on the old server ($(wc -l <"$was") lines)"
  else
    diff "$was" "$now" >>"$STAND_LOG" 2>&1 || true
    fail "$number" "$what" "differs: $({ diff "$was" "$now" 2>&1 || true; } | grep -E '^[<>]|No such' | head -n 4 | tr '\n|' '  ' | cut -c1-400)"
  fi
}

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json); }

call() {
  ANSWER=$(ctl "$@" 2>/tmp/ctl.err) || true
  [ -n "$ANSWER" ] || ANSWER=$(cat /tmp/ctl.err)
  log "$* -> $ANSWER"
  jq -e '.ok' <<<"$ANSWER" >/dev/null 2>&1
}

made() {
  call "$@" && jq -r '.data.id // .data.task.id' <<<"$ANSWER"
}

answers() { ctl "$1" | jq -e '.ok' >/dev/null; }

row_of() {
  ctl "$1" pageSize=100 | jq -c --arg id "$2" '.data.data[] | select(.id == $id)'
}

state_is() {
  local row
  row=$(row_of "$1" "$2") || return 1
  log "$1: $row"
  jq -e --arg state "$3" '.state == $state' <<<"$row" >/dev/null
}

gone_from() { [ -z "$(row_of "$1" "$2")" ]; }

task_is_over() {
  case $(ctl task.get "id=$TASK" | jq -r '.data.state') in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}

wait_task() {
  eventually 900 task_is_over || true
  ANSWER=$(ctl task.get "id=$TASK") || true
  log "task.get: $ANSWER"
  TASK_STATE=$(jq -r '.data.state' <<<"$ANSWER")
}

task_ends_done() { wait_task && [ "$TASK_STATE" = "done" ]; }

sql() {
  (cd /tmp && runuser -u postgres -- env PGOPTIONS='-c search_path=keel' psql -d keel -AtXqc "$1") 2>>"$STAND_LOG"
}

site_rows() {
  sql "SELECT name || ' ' || state || ' ' || coalesce(step, '') FROM hosting_backup_rebuild WHERE site_id IS NOT NULL ORDER BY name"
}

site_state() {
  sql "SELECT state FROM hosting_backup_rebuild WHERE name = '$1'"
}

home_of() { getent passwd "$1" | cut -d: -f6; }
as_user() { local user=$1; shift; runuser -u "$user" -- /bin/sh -c "$1"; }

manifest() {
  (cd "$1" && find . -printf '%p|%y|%u:%g|%m|%l\n' | sort \
    && find . -type f -print0 | sort -z | xargs -0 -r sha256sum)
}

maria_dump() {
  mariadb-dump --skip-comments --order-by-primary --routines --triggers --events "$1" \
    | sed -E 's/DEFINER=`[^`]*`@`[^`]*`/DEFINER=x/g'
}

pg_of() {
  (cd /tmp && runuser -u "$PG_OWNER" -- "$@")
}

pg_dumped() {
  pg_of pg_dump -h "$PG_SOCKET" -p "$PG_PORT" --no-owner --no-privileges "$1" \
    | grep -vE '^(--|\\restrict|\\unrestrict|$)'
}

pg_owners() {
  pg_of psql -h "$PG_SOCKET" -p "$PG_PORT" -d "$1" -AtXc \
    "SELECT tablename || ' ' || tableowner FROM pg_tables WHERE schemaname = 'public' ORDER BY 1"
}

as_maria() {
  local user=$1 database=$2
  MYSQL_PWD=$DB_PASSWORD mariadb --batch --skip-column-names -u "$user" "$database" -e "$3"
}

as_pg() {
  PGPASSWORD=$PG_PASSWORD psql -h 127.0.0.1 -p "$PG_PORT" -U "$1" -d "$2" -AtXq -v ON_ERROR_STOP=1 -c "$3"
}

maria_works() {
  as_maria "${1}_app" "${1}_wp" \
    "SELECT COUNT(*) FROM latest; CREATE TABLE probe (a INT); INSERT INTO probe VALUES (1); ALTER TABLE probe ADD b INT; DROP TABLE probe"
}

pg_works() {
  as_pg "${1}_pg" "${1}_pg" "BEGIN; SELECT count(*) FROM last_orders;
    INSERT INTO orders (id, note) VALUES (100000, 'probe');
    SELECT 1 / has_sequence_privilege('orders_id_seq', 'USAGE')::int;
    ALTER TABLE orders ADD probe int; ROLLBACK"
}

served_fingerprint() {
  openssl s_client -connect 127.0.0.1:443 -servername "$1" </dev/null 2>/dev/null \
    | openssl x509 -noout -fingerprint -sha256 2>/dev/null
}

over_https() {
  curl -sS --fail --max-time 20 --cacert "$FACTS/ca.pem" --resolve shop.test:443:127.0.0.1 \
    https://shop.test/index.php
}

over_http() {
  curl -sS --fail --max-time 20 --resolve shop.test:80:127.0.0.1 http://shop.test/index.php
}

page_is() { [ "$("$1")" = "$(cat "$FACTS/page.txt")" ]; }

ftp_as() {
  curl -sS --fail --max-time 60 --ssl -k --user "$FTP_LOGIN:$FTP_PASSWORD" "$@"
}

ftp_reads() {
  ftp_as ftp://127.0.0.1/from-ftp.txt | cmp - <(printf 'sent over FTP\n')
}

ftp_writes() {
  printf 'after the restore\n' >/tmp/after.txt \
    && ftp_as -T /tmp/after.txt ftp://127.0.0.1/after.txt \
    && [ "$(stat -c %U "$(home_of "$SHOP_USER")/shop.test/after.txt")" = "$SHOP_USER" ]
}

signs_in() {
  jq -n --arg login "$1" --arg password "$2" '{login: $login, password: $password}' \
    | curl -sS -k -H 'Content-Type: application/json' --data-binary @- "$PANEL/api/v1/call/auth.login" \
    | jq -e '.ok'
}

refused_by_limit() {
  ! call "$@" && jq -e '.error | tostring | test("limit")' <<<"$ANSWER"
}

limits_into() {
  local dir=$1 name account
  for name in R C1 C2; do
    account=${name}_ID
    ctl keel.limit.get "account=${!account}" | jq -S .data >"$dir/limits-$name.json" || true
    ctl keel.account.get "id=${!account}" | jq -S .data >"$dir/account-$name.json" || true
  done
}

install_panel() {
  run_fact apt-get update -q \
    && run_fact apt-get install -y -q --no-install-recommends jq ca-certificates curl openssl \
    && run_fact bash bin/deploy/install.sh --product panel --binary "$STAND/bin/keel" \
      --listen 127.0.0.1:1500 --yes \
    && eventually 180 answers keel.product.list
}

create_admin() {
  local key
  key=$(journalctl -u keel.service --no-pager -o cat | grep -oE '/setup\?key=kok_[0-9a-f]{64}' \
    | tail -n 1 | sed 's/^.*key=//')
  [ -n "$key" ] || return 1
  jq -n --arg key "$key" --arg password "$ADMIN_PASSWORD" \
    '{key: $key, login: "root", password: $password}' \
    | curl -sS -k -H 'Content-Type: application/json' --data-binary @- "$PANEL/api/v1/call/keel.setup.admin" \
    | jq -e '.ok'
}

postgresql_is_installed() {
  TASK=$(made hosting.database.postgresql.install "port=$PG_PORT" php=true) \
    && task_ends_done
}

postgresql_server() {
  ctl hosting.database.server.list pageSize=100 \
    | jq -r 'first(.data.data[] | select(.id != "local") | .id)'
}

account_with_limits() {
  local account=$1
  shift
  local pair
  for pair in "$@"; do
    call keel.limit.set "account=$account" "key=${pair%=*}" "value=${pair#*=}" || return 1
  done
}

principal() {
  local login=$1 account=$2 id
  id=$(made keel.principal.create "login=$login" level=user "account=$account") \
    && call auth.password.set "principal=$id" "password=$CUSTOMER_PASSWORD"
}

hosting_user() {
  local id
  id=$(made hosting.user.create "name=$1" "account=$2") \
    && eventually 120 state_is hosting.user.list "$id" active \
    && printf '%s\n' "$id"
}

user_name() { row_of hosting.user.list "$1" | jq -r .name; }

site() {
  local id
  id=$(made hosting.site.create "user=$1" "domain=$2" "php=\"$PHP\"") \
    && eventually 180 state_is hosting.site.list "$id" active \
    && printf '%s\n' "$id"
}

database() {
  local name=$1 owner=$2 login=$3 password=$4 id
  shift 4
  id=$(made hosting.database.create "name=$name" "owner=$owner" access=new "login=$login" \
    "password=$password" read=true write=true change=true "$@") \
    && eventually 180 state_is hosting.database.list "$id" active \
    && printf '%s\n' "$id"
}

fill_maria() {
  as_maria "$1" "$2" "
    CREATE TABLE posts (id INT PRIMARY KEY AUTO_INCREMENT, title VARCHAR(100)) CHARACTER SET utf8mb4;
    CREATE TABLE audit (id INT PRIMARY KEY AUTO_INCREMENT, post INT);
    CREATE TRIGGER posts_added AFTER INSERT ON posts FOR EACH ROW INSERT INTO audit (post) VALUES (NEW.id);
    INSERT INTO posts (title) SELECT CONCAT('post ', seq, ' of $2') FROM seq_1_to_500;
    INSERT INTO posts (title) VALUES ('árvíztűrő, quote '' and backslash \\\\');
    CREATE VIEW latest AS SELECT id, title FROM posts ORDER BY id DESC LIMIT 5;"
}

fill_pg() {
  as_pg "$1" "$2" "
    CREATE TABLE orders (id serial PRIMARY KEY, note text NOT NULL);
    INSERT INTO orders (note) SELECT 'order ' || n FROM generate_series(1, 500) n;
    INSERT INTO orders (note) VALUES (E'árvíztűrő, tab\there');
    CREATE VIEW last_orders AS SELECT * FROM orders ORDER BY id DESC LIMIT 5;"
}

shop_files() {
  local home root
  home=$(home_of "$SHOP_USER")
  root=$home/shop.test
  as_user "$SHOP_USER" "
    set -e
    umask 022
    rm -f '$root/index.html'
    mkdir -p '$root/nested/deeper' '$root/empty' '$root/private' '$root/many' '$home/.ssh'
    printf 'styles\n' >'$root/nested/deeper/site.css'
    printf 'secret\n' >'$root/private/secret.txt'
    chmod 0600 '$root/private/secret.txt'
    chmod 0750 '$root/private'
    printf 'unicode\n' >'$root/nested/űrlap és más.txt'
    ln -s index.php '$root/link.php'
    head -c 1073741824 /dev/urandom >'$root/big.bin'
    head -c 12000000 /dev/urandom | split -b 4000 -a 3 - '$root/many/f'
    printf 'outside the site\n' >'$home/notes.txt'
    printf 'ssh-ed25519 AAAA stand\n' >'$home/.ssh/authorized_keys'
  " || return 1
  cat >/tmp/config.php <<END
<?php
const MARIA_USER = '${SHOP_USER}_app';
const MARIA_PASSWORD = '$DB_PASSWORD';
const MARIA_DB = '${SHOP_USER}_wp';
const PG_DSN = 'host=127.0.0.1 port=$PG_PORT dbname=${SHOP_USER}_pg user=${SHOP_USER}_pg password=$PG_PASSWORD';
END
  cat >/tmp/index.php <<'END'
<?php
require __DIR__ . '/config.php';
$maria = new mysqli('localhost', MARIA_USER, MARIA_PASSWORD, MARIA_DB);
$posts = $maria->query("SELECT COUNT(*), MD5(GROUP_CONCAT(title ORDER BY id)) FROM posts")->fetch_row();
$pg = pg_connect(PG_DSN);
$orders = pg_fetch_row(pg_query($pg, "SELECT count(*), md5(string_agg(note, ',' ORDER BY id)) FROM orders"));
echo "posts $posts[0] $posts[1] orders $orders[0] $orders[1]";
END
  install -m 0600 -o "$SHOP_USER" -g "$SHOP_USER" /tmp/config.php "$root/config.php" \
    && install -m 0644 -o "$SHOP_USER" -g "$SHOP_USER" /tmp/index.php "$root/index.php"
}

blog_files() {
  local home
  home=$(home_of "$BLOG_USER")
  as_user "$BLOG_USER" "
    set -e
    umask 022
    mkdir -p '$home/blog.test/posts'
    head -c 3000000 /dev/urandom >'$home/blog.test/posts/picture.jpg'
    printf '<h1>blog</h1>\n' >'$home/blog.test/index.html'
    printf 'a site with no backup\n' >'$home/bare.test/own.txt'
  "
}

certificate() {
  (cd "$FACTS" \
    && openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj '/CN=stand ca' \
      -keyout ca.key -out ca.pem \
    && openssl req -newkey rsa:2048 -nodes -subj '/CN=shop.test' -keyout shop.key -out shop.csr \
    && openssl x509 -req -in shop.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 20 -out shop.leaf \
      -extfile <(printf 'subjectAltName=DNS:shop.test\nextendedKeyUsage=serverAuth\n') \
    && cat shop.leaf ca.pem >shop.pem \
    && openssl x509 -in shop.leaf -noout -fingerprint -sha256 >fingerprint.txt)
}

upload_certificate() {
  call hosting.certificate.upload "site=$SHOP_SITE" "certificate=$(jq -Rs . "$FACTS/shop.pem")" \
    "key=$(jq -Rs . "$FACTS/shop.key")" \
    && eventually 180 serves_the_certificate
}

serves_the_certificate() { [ "$(served_fingerprint shop.test)" = "$(cat "$FACTS/fingerprint.txt")" ]; }

ftp_account() {
  local id
  id=$(made hosting.ftp.create "site=$SHOP_SITE" name=shopftp "password=$FTP_PASSWORD") \
    && eventually 120 state_is hosting.ftp.list "$id" active \
    && FTP_LOGIN=$(row_of hosting.ftp.list "$id" | jq -r .login)
}

copy_of() {
  [ "$(sql "SELECT count(*) FROM hosting_backup b JOIN backup_copy c ON c.source_id = b.id AND c.state = 'stored' WHERE b.site_id = '$1' AND b.state = 'active'")" -ge 1 ]
}

stored_copies() { [ "$(sql "SELECT count(*) FROM backup_copy WHERE state = 'stored'")" -ge "$1" ]; }

backup_of_site() {
  call hosting.backup.create "site=$1" && eventually 900 copy_of "$1"
}

backup_of_panel() {
  local storage=$1 before
  before=$(sql "SELECT count(*) FROM backup_copy WHERE state = 'stored'")
  call backup.schedule.edit enabled=true every=day "at=$FAR" keepLocal=1 "storage=$storage" keepRemote=5 \
    && call backup.schedule.run \
    && eventually 600 stored_copies $((before + 1))
}

keep_facts() {
  local name
  declare -p R_ID C1_ID C2_ID SHOP_ID BLOG_ID SHOP_USER BLOG_USER SHOP_SITE BLOG_SITE BARE_SITE \
    CRON_ID FTP_LOGIN STORAGE_ID FAR PHP | sed 's/^declare -[-a-z]* //' >"$FACTS/ids.env"
  manifest "$(home_of "$SHOP_USER")/shop.test" >"$FACTS/files-shop.test" \
    && manifest "$(home_of "$BLOG_USER")/blog.test" >"$FACTS/files-blog.test" \
    && maria_dump "${SHOP_USER}_wp" >"$FACTS/maria-shop.test" \
    && maria_dump "${BLOG_USER}_wp" >"$FACTS/maria-blog.test" \
    && pg_dumped "${SHOP_USER}_pg" >"$FACTS/pg.sql" \
    && pg_owners "${SHOP_USER}_pg" >"$FACTS/pg-owners.txt" \
    && over_https >"$FACTS/page.txt" \
    && limits_into "$FACTS" \
    && ctl hosting.schedule.get "id=$CRON_ID" | jq -S '.data | {name, kind, command, schedule, timezone}' >"$FACTS/schedule.json" \
    || return 1
  for name in SHOP_USER BLOG_USER; do
    stat -c '%U:%G %a' "$(home_of "${!name}")" >"$FACTS/home-$name.txt" \
      && find "$(home_of "${!name}")" -mindepth 1 -maxdepth 1 -printf '%f\n' | sort >"$FACTS/list-$name.txt" \
      || return 1
  done
}

phase_old() {
  must A0 "the panel installed on the old server" install_panel || return
  must A0 "the first administrator" create_admin || return
  FAR=$(date -u -d '+12 hours' +%H:00)
  PHP=$(find /etc/php -mindepth 1 -maxdepth 1 -printf '%f\n' | sort -V | tail -n 1)
  call keel.component.list pageSize=100 || true
  must A0 "PostgreSQL for customers installed" postgresql_is_installed || return
  PG_SERVER=$(postgresql_server)

  R_ID=$(made keel.account.create kind=reseller) || true
  C1_ID=$(made keel.account.create kind=user "parent=$R_ID") || true
  C2_ID=$(made keel.account.create kind=user "parent=$R_ID") || true
  must A1 "a reseller, two customers and their limits" eval '
    account_with_limits "$R_ID" hosting.users=7 \
    && account_with_limits "$C1_ID" hosting.site.max=1 hosting.ftp.max=1 hosting.database.max=2 \
    && account_with_limits "$C2_ID" hosting.site.max=3 hosting.database.max=1 \
    && principal c1 "$C1_ID" && principal c2 "$C2_ID"' || return
  SHOP_ID=$(hosting_user shop "$C1_ID") || true
  BLOG_ID=$(hosting_user blog "$C2_ID") || true
  must A2 "two hosting users" test -n "$SHOP_ID" -a -n "$BLOG_ID" || return
  SHOP_USER=$(user_name "$SHOP_ID")
  BLOG_USER=$(user_name "$BLOG_ID")
  SHOP_SITE=$(site "$SHOP_ID" shop.test) || true
  BLOG_SITE=$(site "$BLOG_ID" blog.test) || true
  BARE_SITE=$(site "$BLOG_ID" bare.test) || true
  must A2 "three sites" test -n "$SHOP_SITE" -a -n "$BLOG_SITE" -a -n "$BARE_SITE" || return
  must A3 "MariaDB databases with their users" eval '
    database "${SHOP_USER}_wp" "$SHOP_ID" "${SHOP_USER}_app" "$DB_PASSWORD" \
    && database "${BLOG_USER}_wp" "$BLOG_ID" "${BLOG_USER}_app" "$DB_PASSWORD"' || return
  must A3 "a PostgreSQL database with its user" \
    database "${SHOP_USER}_pg" "$SHOP_ID" "${SHOP_USER}_pg" "$PG_PASSWORD" "server=$PG_SERVER" || return
  must A3 "rows, a view and a trigger, written with the logins of the customers" eval '
    fill_maria "${SHOP_USER}_app" "${SHOP_USER}_wp" \
    && fill_maria "${BLOG_USER}_app" "${BLOG_USER}_wp" \
    && fill_pg "${SHOP_USER}_pg" "${SHOP_USER}_pg"' || return
  verdict A3 "the login of the shop with MariaDB on the old server" "reads, writes and alters" "it cannot" \
    maria_works "$SHOP_USER"
  verdict A3 "the login of the shop with PostgreSQL on the old server" "reads, writes and alters" "it cannot" \
    pg_works "$SHOP_USER"
  must A4 "the files of the sites" eval 'shop_files && blog_files' || return
  must A4 "an FTP account" ftp_account || return
  must A4 "a file sent over FTP" eval '
    printf "sent over FTP\n" >/tmp/from-ftp.txt && ftp_as -T /tmp/from-ftp.txt ftp://127.0.0.1/from-ftp.txt' || return
  verdict A4 "the FTP account reads on the old server" "it does" "it does not" ftp_reads
  CRON_ID=$(made hosting.schedule.create "user=$SHOP_ID" name=tick \
    "command=$(jq -n --arg to "$(home_of "$SHOP_USER")/cron-ran" '"date >> " + $to')" \
    'schedule=* * * * *') || true
  must A5 "a schedule entry that runs" eventually 200 test -s "$(home_of "$SHOP_USER")/cron-ran" || return
  must A6 "a certificate of the customer served over HTTPS" eval 'certificate && upload_certificate' || return
  verdict A6 "the site over HTTPS on the old server" "it reads both databases" "it does not answer" \
    eventually 60 over_https
  verdict A7 "a second FTP account over the limit" "refused" "not refused" \
    refused_by_limit --as c1 hosting.ftp.create "site=$SHOP_SITE" name=second "password=$FTP_PASSWORD"

  STORAGE_ID=$(made backup.storage.create name=stand "endpoint=$STORAGE" bucket=copies folder=server1 \
    "accessKey=$S3_KEY" "secretKey=$S3_SECRET" addressing=path encrypt=true \
    "password=$COPIES_PASSWORD" saved=true) || true
  must B1 "the storage for the copies" test -n "$STORAGE_ID" || return
  must B1 "the rule of site backups sends to the storage" call hosting.backup.rule.edit enabled=true \
    every=day "at=$FAR" keepLocal=1 keepRemote=5 "storage=$STORAGE_ID" || return
  must B2 "the backup of shop.test is in the storage" backup_of_site "$SHOP_SITE" || return
  must B2 "the backup of blog.test is in the storage" backup_of_site "$BLOG_SITE" || return
  must B3 "what must come back is written down" keep_facts || return
  must B4 "the backup of the panel is in the storage, after the sites" backup_of_panel "$STORAGE_ID"
}

fetch_panel() {
  (cd /var/lib/keel && runuser -u keel -- env "KEEL_STORAGE_ACCESS_KEY=$S3_KEY" \
    "KEEL_STORAGE_SECRET_KEY=$S3_SECRET" "KEEL_STORAGE_PASSWORD=$COPIES_PASSWORD" \
    "$KEEL" backup fetch --url "$STORAGE" --bucket copies --folder server1) >out/fetch.txt 2>&1
  local status=$?
  cat out/fetch.txt >>"$STAND_LOG"
  return "$status"
}

restore_panel() {
  local archive
  archive=$(find /var/lib/keel/backups -maxdepth 1 -name '*.tar.zst' | head -n 1)
  [ -n "$archive" ] && systemctl stop keel.service || return 1
  (cd /var/lib/keel && runuser -u keel -- "$KEEL" restore "$archive" --with-secret-key \
    --passphrase-file "$archive.passphrase") >>"$STAND_LOG" 2>&1 || return 1
  local tree=${archive%.tar.zst}.etc
  if [ -f "$tree/agent.yaml" ]; then
    install -m 0640 -o root -g keel "$tree/agent.yaml" /etc/keel/agent.yaml \
      && systemctl restart keel-privileged.service || return 1
  fi
  rm "$archive.passphrase" && systemctl start keel.service && eventually 180 answers keel.product.list
}

listed() {
  ANSWER=$(ctl --as root hosting.backup.rebuild.list pageSize=100) || true
  log "hosting.backup.rebuild.list: $ANSWER"
  jq -r '.data.data[] | select(.site != null) | "\(.domain) \(.state)"' <<<"$ANSWER" | sort
}

listed_reason() {
  ctl --as root hosting.backup.rebuild.list pageSize=100 \
    | jq -r --arg domain "$1" '.data.data[] | select(.domain == $domain) | .reason // ""'
}

plan_reads() { [ "$(listed)" = "$1" ]; }

list_reads() {
  local number=$1 what=$2 expected=$3 got
  eventually 180 plan_reads "$expected" || true
  got=$(listed)
  verdict "$number" "$what" "$(tr '\n' ' ' <<<"$expected")" "$(tr '\n' ' ' <<<"$got")" test "$got" = "$expected"
}

delete_postgresql_rows() {
  local database login
  database=$(ctl hosting.database.list pageSize=100 \
    | jq -r --arg name "${SHOP_USER}_pg" '.data.data[] | select(.name == $name) | .id')
  login=$(ctl hosting.database.user.list pageSize=100 \
    | jq -r --arg name "${SHOP_USER}_pg" '.data.data[] | select(.name == $name) | .id')
  call hosting.database.delete "ids=[\"$database\"]" \
    && eventually 120 gone_from hosting.database.list "$database" \
    && call hosting.database.user.delete "ids=[\"$login\"]" \
    && eventually 120 gone_from hosting.database.user.list "$login"
}

user_is_retried() {
  eventually 120 state_is hosting.user.list "$1" error \
    && call hosting.user.repair "id=$1" \
    && eventually 120 state_is hosting.user.list "$1" active \
    && systemctl restart keel.service \
    && eventually 180 answers keel.product.list
}

phase_restore() {
  must R0 "the panel installed on a clean server" install_panel || return
  must R1 "keel backup fetch brings the copy of the panel" fetch_panel || return
  verdict R1 "what keel backup fetch tells to run" "keel restore with the passphrase file" "not named" \
    grep -q -- '--passphrase-file' out/fetch.txt
  must R2 "keel restore as the operator guide says" restore_panel || return
  verdict R3 "the administrator signs in with the former password" "he does" "he does not" \
    signs_in root "$ADMIN_PASSWORD"
  verdict R3 "the customer c1 signs in with the former password" "does" "does not" signs_in c1 "$CUSTOMER_PASSWORD"
  verdict R3 "the customer c2 signs in with the former password" "does" "does not" signs_in c2 "$CUSTOMER_PASSWORD"

  list_reads L1 "the list of what comes back before PostgreSQL is there" \
    $'bare.test barred\nblog.test ready\nshop.test short'
  verdict L1 "the reason at shop.test" "it names the PostgreSQL database" "$(listed_reason shop.test)" \
    eval 'listed_reason shop.test | grep -qF "${SHOP_USER}_pg"'
  note L1 "the reason at bare.test, which never had a backup" "$(listed_reason bare.test)"

  must P1 "the rule of site backups turned off until the sites are back" call hosting.backup.rule.edit \
    enabled=false every=day "at=$FAR" keepLocal=1 keepRemote=5 "storage=$STORAGE_ID"
  must P2 "Retry at the owner of the PostgreSQL database, the other user is left to the button" \
    user_is_retried "$SHOP_ID" || return
  TASK=$(made hosting.database.postgresql.install "port=$PG_PORT" php=true) || true
  wait_task
  note P3 "the first install of PostgreSQL" \
    "task $TASK_STATE: $(jq -c '.data.error' <<<"$ANSWER" | tr '|' ' ' | cut -c1-300)"
  must P3 "the former PostgreSQL database and user deleted in the panel" delete_postgresql_rows || return
  must P3 "PostgreSQL installed once more" postgresql_is_installed || return
  PG_SERVER=$(postgresql_server)
  must P4 "the PostgreSQL database and its user made under the same names" \
    database "${SHOP_USER}_pg" "$SHOP_ID" "${SHOP_USER}_pg" "$PG_PASSWORD" "server=$PG_SERVER" || return
  list_reads L2 "the list of what comes back once PostgreSQL is there" \
    $'bare.test barred\nblog.test ready\nshop.test ready'
}

press() {
  TASK=$(made --as root hosting.backup.rebuild)
}

content_of() {
  local number=$1 domain=$2 user
  case $domain in
    shop.test) user=$SHOP_USER ;;
    blog.test) user=$BLOG_USER ;;
  esac
  manifest "$(home_of "$user")/$domain" >"out/files-$domain" 2>>"$STAND_LOG" || true
  same "$number" "files, checksums, owners and modes of $domain" "$FACTS/files-$domain" "out/files-$domain"
  maria_dump "${user}_wp" >"out/maria-$domain" 2>>"$STAND_LOG" || true
  same "$number" "tables, rows, view and trigger of ${user}_wp" "$FACTS/maria-$domain" "out/maria-$domain"
  verdict "$number" "the login of ${user}_app with its former password" "reads, writes and alters" "it cannot" \
    maria_works "$user"
  if [ "$domain" = shop.test ]; then
    pg_dumped "${user}_pg" >out/pg.sql 2>>"$STAND_LOG" || true
    same "$number" "schema and rows of the PostgreSQL database ${user}_pg" "$FACTS/pg.sql" out/pg.sql
    verdict "$number" "the login of ${user}_pg with the same password" "reads, writes and alters" "it cannot" \
      pg_works "$user"
    note "$number" "owners of the PostgreSQL tables, old server and this one" \
      "$(tr '\n' ' ' <"$FACTS/pg-owners.txt")/ $(pg_owners "${user}_pg" 2>>"$STAND_LOG" | tr '\n' ' ')"
  fi
}

nothing_is_left_behind() {
  local number=$1 name extra left
  for name in SHOP_USER BLOG_USER; do
    extra=$(comm -13 "$FACTS/list-$name.txt" \
      <(find "$(home_of "${!name}")" -mindepth 1 -maxdepth 1 -printf '%f\n' | sort) | tr '\n' ' ')
    verdict "$number" "entries in the home of ${!name} that the old server did not have" "none" "$extra" \
      test -z "$extra"
    find "$(home_of "${!name}")" -mindepth 1 -maxdepth 1 -printf '%f\n' | sort >"out/list-$name.txt"
    note "$number" "in the home of ${!name} on the old server and not here" \
      "$(comm -23 "$FACTS/list-$name.txt" "out/list-$name.txt" | tr '\n' ' ')"
  done
  left=$(find /var/lib/keel-panel-transfer /var/lib/keel-panel-dumps -mindepth 1 2>/dev/null | head -n 5 | tr '\n' ' ')
  verdict "$number" "the folders of fetched copies and dumps" "empty" "$left" test -z "$left"
}

phase_whole() {
  local before after preview
  before=$(listed)
  preview=$(ctl --as root hosting.backup.rebuild.preview | jq -c .data) || true
  note W0 "the window before the press" "$(tr '|' ' ' <<<"$preview" | cut -c1-900)"
  verdict W0 "the hosting user of blog.test before the press" "not on the server" "it is there already" \
    eval '! getent passwd "$BLOG_USER"'
  must W1 "the press of the restore of all sites" press || return
  verdict W1 "the task of the restore" "done" "not done" task_ends_done
  jq -r '.data.logTail[]?' <<<"$ANSWER" >out/task.txt || true
  after=$(listed)
  log "before: $before"
  verdict L3 "the list after the task" "shop.test and blog.test done, bare.test barred" \
    "$(tr '\n' ' ' <<<"$after")" test "$after" = $'bare.test barred\nblog.test done\nshop.test done'
  verdict W2 "the hosting user of blog.test" "made by the restore" "it is not active" \
    state_is hosting.user.list "$BLOG_ID" active
  content_of C1 shop.test
  content_of C2 blog.test
  local name
  for name in SHOP_USER BLOG_USER; do
    stat -c '%U:%G %a' "$(home_of "${!name}")" >"out/home-$name.txt" 2>>"$STAND_LOG" || true
    same C3 "owner and mode of the home of ${!name}" "$FACTS/home-$name.txt" "out/home-$name.txt"
  done
  nothing_is_left_behind C4
  verdict C5 "bare.test, which had no backup" "its file is not there" "its file is there" \
    test ! -e "$(home_of "$BLOG_USER")/bare.test/own.txt"

  verdict H1 "the site over plain http" "answers with the rows of both databases" "it does not" \
    eventually 90 page_is over_http
  local state
  state=$(ctl hosting.certificate.list pageSize=100 | jq -c '.data.data[] | {domain, state, reason: (.error // .reason)}') || true
  note H2 "the uploaded certificate after the restore, before it is uploaded again" \
    "$(tr '\n|' '  ' <<<"$state" | cut -c1-300); on 443: $(served_fingerprint shop.test || true)"
  if ! serves_the_certificate; then
    verdict H2 "the panel does not call a certificate it cannot serve active" "it does not" "it says active" \
      eventually 120 eval '! ctl hosting.certificate.list pageSize=100 | jq -e "[.data.data[] | select(.state == \"active\")] | length > 0"'
    verdict H3 "the same certificate uploaded again by the customer" "served" "not served" upload_certificate
  fi
  verdict H4 "the site over HTTPS with the certificate of the customer" "the same page as on the old server" \
    "it does not" eventually 90 page_is over_https

  verdict F1 "the FTP account with its former password" "logs in and reads its file" "it does not" \
    eventually 180 ftp_reads
  verdict F2 "the FTP account writes" "the file belongs to the hosting user" "it does not" ftp_writes

  ctl hosting.schedule.get "id=$CRON_ID" | jq -S '.data | {name, kind, command, schedule, timezone}' >out/schedule.json || true
  same S1 "the schedule entry in the panel" "$FACTS/schedule.json" out/schedule.json
  note S2 "the schedule before an administrator confirms it" \
    "$([ -s "$(home_of "$SHOP_USER")/cron-ran" ] && echo 'already ran' || echo 'has not run')"
  verdict S3 "the confirmation of the schedule entry" "accepted" "refused" \
    eval '[ -s "$(home_of "$SHOP_USER")/cron-ran" ] || call --as root hosting.schedule.confirm "id=$CRON_ID"'
  verdict S4 "the schedule entry runs" "it ran" "it did not run within 200s" \
    eventually 200 test -s "$(home_of "$SHOP_USER")/cron-ran"

  limits_into out
  local one
  for one in R C1 C2; do
    same M1 "limits of the account $one" "$FACTS/limits-$one.json" "out/limits-$one.json"
    same M2 "kind, parent and state of the account $one" "$FACTS/account-$one.json" "out/account-$one.json"
  done
  verdict M3 "a second FTP account of c1 over its limit" "refused" "not refused" \
    refused_by_limit --as c1 hosting.ftp.create "site=$SHOP_SITE" name=second "password=$FTP_PASSWORD"
  verdict M3 "a second site of c1 over its limit" "refused" "not refused" \
    refused_by_limit --as c1 hosting.site.create "user=$SHOP_ID" domain=second.test
}

written() {
  local home
  home=$(home_of "$SHOP_USER")
  du -sb "$home" 2>/dev/null | cut -f1
}

half_written() {
  local bytes
  case $(sql "SELECT state || ' ' || coalesce(step, '') FROM hosting_backup_rebuild WHERE name = 'shop.test'") in
    "running unpacking") ;;
    done*|failed*|partial*) return 2 ;;
    *) return 1 ;;
  esac
  bytes=$(written)
  [ "${bytes:-0}" -gt 100000000 ]
}

wait_for_half_written() {
  local deadline=$((SECONDS + 900)) status
  while [ "$SECONDS" -lt "$deadline" ]; do
    status=0
    half_written || status=$?
    [ "$status" -eq 1 ] || return "$status"
    sleep 0.1
  done
  return 1
}

panel_pid() { systemctl show --value --property MainPID keel.service; }

panel_is_back() {
  local pid
  pid=$(panel_pid)
  [ "$pid" != 0 ] && [ "$pid" != "$1" ] && answers keel.product.list
}

phase_killed() {
  local pid step bytes killed full domain rows first unfinished=
  must K0 "the press of the restore of all sites" press || return
  if ! wait_for_half_written; then
    not_proven K1 "the kill in the middle of unpacking" "shop.test was never seen half written"
    return
  fi
  pid=$(panel_pid)
  killed=$(date +%s)
  kill -9 "$pid"
  bytes=$(written)
  step=$(sql "SELECT state || ' ' || coalesce(step, '') FROM hosting_backup_rebuild WHERE name = 'shop.test'")
  full=$(stat -c %s "$(home_of "$SHOP_USER")/shop.test/big.bin" 2>/dev/null || echo 0)
  verdict K1 "the panel killed while shop.test unpacks" \
    "at '$step' with $bytes bytes of the home written, big.bin at $full of 1073741824" \
    "the site was at '$step' with $bytes bytes at the kill" \
    test "$step" = "running unpacking" -a "$bytes" -lt 1073741824
  must K2 "the panel starts again by itself" eventually 180 panel_is_back "$pid" || return
  wait_task
  first=$TASK_STATE
  note K2 "the agent, which the kill does not reach" \
    "$(journalctl -u keel-privileged.service --since "@$killed" --no-pager -o cat | grep -m 1 -oE 'op=hosting\.backup\.unpack .*(outcome=[^ ]+ elapsed_ms=[0-9]+)' | grep -oE 'outcome=.*' || echo 'no unpack ended after the kill')"
  rows=$(site_rows)
  note K3 "the task after the restart" \
    "$first; rows: $(tr '\n' ' ' <<<"$rows"); error: $(jq -c '.data.error' <<<"$ANSWER" | tr '|' ' ' | cut -c1-200)"
  jq -r '.data.logTail[]?' <<<"$ANSWER" >out/task.txt || true
  note K3 "the journal of the task" "$(tr '\n|' '  ' <out/task.txt | cut -c1-900)"
  verdict K3 "the task ends after the restart" "$first" "still not over: $first" \
    eval '[[ $first == done || $first == failed ]]'
  verdict K3 "no site is left queued or running" "none" "there is one" \
    eval '! grep -qE " (queued|running)" <<<"$rows"'
  verdict K3 "the journal says the site starts over" "it does" "it does not" \
    grep -q 'restarted in the middle' out/task.txt
  for domain in "${SITES[@]}"; do
    [ "$(site_state "$domain")" = "done" ] || unfinished+="$domain "
  done
  if [ -n "$unfinished" ]; then
    for domain in "${SITES[@]}"; do
      [ "$(site_state "$domain")" != "done" ] || content_of K4 "$domain"
    done
    must K5 "a repeat for $unfinished" press || return
    verdict K5 "the task of the repeat" "done" "not done" task_ends_done
    rows=$(site_rows)
    verdict K5 "the sites after the repeat" "shop.test and blog.test done" "$(tr '\n' ' ' <<<"$rows")" \
      eval '[ "$(site_state shop.test)" = "done" ] && [ "$(site_state blog.test)" = "done" ]'
  else
    verdict K5 "a further press after the resumed task" "refused: nothing is left" "it was accepted" \
      eval '! call --as root hosting.backup.rebuild'
  fi
  content_of K6 shop.test
  content_of K6 blog.test
  nothing_is_left_behind K7
}

if [ "$phase" = restore ] || [ "$phase" = whole ] || [ "$phase" = killed ]; then
  # shellcheck disable=SC1091
  . "$FACTS/ids.env"
fi
keep_journal() {
  journalctl --no-pager -b -u keel.service -u keel-privileged.service -u nginx.service \
    -u vsftpd.service >"out/logs/$phase-journal.log" 2>&1 || true
}
trap keep_journal EXIT
set +e
"phase_$phase" | tee -a out/results.txt
