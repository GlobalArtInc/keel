#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
source "$here/panel-vm.sh" --help >/dev/null
cd /

INSTALLER=https://dl.globalart.hu/keel/install.sh
ADDRESS=127.0.0.1:1500
WAIT=120
WORK=$(mktemp -d)
DATABASE_PASSWORD=
PHP_DOMAIN=php-$DOMAIN
PHP_ROOT=$HOME_DIR/$PHP_DOMAIN
LINK_DOMAIN=link-$DOMAIN
LINK_TARGET=/srv/keel-check-$STAMP
OWN_DOMAIN=own-$DOMAIN
OWN_TARGET=$HOME_DIR/own-files
passed=0

check() {
  local name=$1
  shift
  if "$@"; then
    say "ok $name"
    passed=$((passed + 1))
  else
    say "FAIL $name"
    failures=$((failures + 1))
  fi
}

fail() {
  say "FAIL $1"
  failures=$((failures + 1))
  exit 1
}

finish() {
  local code=$?
  rm -rf "$WORK"
  if [ "$code" -ne 0 ] && [ "$failures" -eq 0 ]; then
    say "FAIL the check stopped before its end with exit code $code"
    failures=1
  fi
  say "--- $passed ok, $failures FAIL"
  [ "$failures" -eq 0 ] || exit 1
}

hide_keys() {
  sed -uE 's/(kok|kat)_[0-9a-zA-Z]+/\1_hidden/g'
}

prepare_tools() {
  if command -v curl >/dev/null && command -v zstd >/dev/null; then
    return 0
  fi
  apt-get update -q
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends curl ca-certificates zstd
}

install_published() {
  curl -fsSL "$INSTALLER" | bash -s -- --product "$1" --channel stable --version "$2" --yes 2>&1 | hide_keys
}

answer_code() {
  curl -s -o /dev/null -w '%{http_code}' --connect-timeout 5 --max-time 10 --cacert "$CERT" "https://$ADDRESS$1" 2>/dev/null || true
}

answers_200() {
  [ "$(answer_code "$1")" = 200 ]
}

request() {
  : >"$WORK/body"
  curl -s --connect-timeout 5 --max-time 10 -o "$WORK/body" -w '%{http_code}' -H "Host: $1" "http://127.0.0.1$2" 2>/dev/null || true
}

shows() {
  [ "$(request "$1" "$2")" = 200 ] && [ "$(cat "$WORK/body")" = "$3" ]
}

refuses() {
  [[ $(request "$1" "$2") =~ ^($3)$ ]] && ! grep -qF -- "$4" "$WORK/body"
}

running_version() {
  curl -s --connect-timeout 5 --max-time 10 --cacert "$CERT" "https://$ADDRESS/api/v1/boot" 2>/dev/null \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["keel"]["version"])' 2>/dev/null || true
}

version_is() {
  local found
  found=$(keel --version) || return 1
  say "  keel --version: $found"
  [ "$found" = "keel $1" ]
}

doctor_passes() {
  local out status=0
  out=$(runuser -u keel -- keel doctor 2>&1) || status=$?
  printf '%s\n' "$out" | hide_keys | sed 's/^/  /'
  [ "$status" -eq 0 ]
}

installation_checks() {
  local version=$1 products=$2 unit
  local -a units=(keel.service keel-privileged.service keel-update.path postgresql.service named.service)
  if [ "$products" = dns,panel ]; then
    units+=("${PANEL_UNITS[@]}" "$(php_unit)")
  fi
  say "--- the installation of $version"
  check "keel --version is $version" version_is "$version"
  for unit in "${units[@]}"; do
    check "$unit is active" systemctl is-active --quiet "$unit"
  done
  check "keel doctor reports no failure" doctor_passes
  check "the running service answers version $version" test "$(running_version)" = "$version"
  check "GET https://$ADDRESS/ answers 200" answers_200 /
  say "  port 1500 listens on: $(ss -ltnH 'sport = :1500' | awk '{print $4}' | paste -sd' ' -)"
}

install_and_check() {
  local products=$1 version=$2
  say "--- installing $version with $products from the stable channel"
  install_published "$products" "$version" || fail "the installer of the channel failed for version $version"
  installation_checks "$version" "$products"
}

as_login() {
  MYSQL_PWD=$DATABASE_PASSWORD mariadb --batch --skip-column-names --default-character-set=utf8mb4 -u "$DATABASE_USER" "$DATABASE" "$@"
}

snapshot() {
  as_login -e "SELECT 'table', id, title, HEX(title) FROM items ORDER BY id" &&
    as_login -e "SELECT 'audit', item FROM audit ORDER BY id" &&
    as_login -e "SELECT 'view', id, title FROM item_titles ORDER BY id" &&
    as_login -e "CALL item_title(1)" &&
    sql "SELECT TABLE_TYPE, TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = '$DATABASE' ORDER BY TABLE_NAME" &&
    sql "SELECT ROUTINE_TYPE, ROUTINE_NAME FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = '$DATABASE' ORDER BY ROUTINE_NAME" &&
    sql "SELECT 'TRIGGER', TRIGGER_NAME FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = '$DATABASE' ORDER BY TRIGGER_NAME"
}

login_reads_table() {
  [ "$(as_login -e 'SELECT COUNT(*) FROM items')" = 2 ]
}

login_reads_view() {
  [ "$(as_login -e 'SELECT COUNT(*) FROM item_titles')" = 2 ]
}

login_calls_procedure() {
  [ -n "$(as_login -e 'CALL item_title(1)')" ]
}

same_as_the_copy() {
  snapshot >"$WORK/after" && diff "$WORK/before" "$WORK/after"
}

trigger_fires() {
  as_login -e "INSERT INTO items VALUES (3, 'после возврата')" &&
    [ "$(as_login -e 'SELECT COUNT(*) FROM audit WHERE item = 3')" = 1 ]
}

newer_than_060() {
  [ "$1" != 0.6.0 ] && [ "$(printf '0.6.0\n%s\n' "$1" | sort -V | tail -n 1)" = "$1" ]
}

older_than_062() {
  [ "$1" != 0.6.2 ] && [ "$(printf '0.6.2\n%s\n' "$1" | sort -V | head -n 1)" = "$1" ]
}

definer_locked() {
  local out
  out=$(sql "SHOW CREATE USER 'keel.definer.$DATABASE'@'localhost'") || return 1
  grep -qF 'ACCOUNT LOCK' <<<"$out"
}

plain_site() {
  local made
  made=$(call hosting.site.create "user=$1" "domain=$2" | field data.id) || fail "keel ctl hosting.site.create of $2 failed"
  check "the site $2 turns active" eventually site_state_is "$made" active
}

seed_and_copy() {
  local account id database user task php scripted

  say "--- a site with a database"
  DATABASE_PASSWORD=kc$(openssl rand -hex 18)
  account=$(call keel.account.create kind=user | field data.id) || fail "keel ctl keel.account.create failed"
  id=$(call hosting.user.create "name=$NAME" "account=$account" | field data.id) || fail "keel ctl hosting.user.create failed"
  check "the hosting user $NAME turns active" eventually state_is "$id" active
  site=$(call hosting.site.create "user=$id" "domain=$DOMAIN" | field data.id) || fail "keel ctl hosting.site.create failed"
  check "the site $DOMAIN turns active" eventually site_state_is "$site" active
  php=$(php_version)
  [ -n "$php" ] || fail "no php-fpm under /etc/php"
  scripted=$(call hosting.site.create "user=$id" "domain=$PHP_DOMAIN" "php=\"$php\"" | field data.id) || fail "keel ctl hosting.site.create with PHP failed"
  check "the site $PHP_DOMAIN with PHP $php turns active" eventually site_state_is "$scripted" active
  plain_site "$id" "$LINK_DOMAIN"
  plain_site "$id" "$OWN_DOMAIN"
  database=$(call hosting.database.create "name=$DATABASE" | field data.id) || fail "keel ctl hosting.database.create failed"
  check "the database $DATABASE turns active" eventually database_state_is "$database" active
  user=$(call hosting.database.user.create "name=$DATABASE_USER" "password=\"$DATABASE_PASSWORD\"" "databases=[\"$database\"]" | field data.id) || fail "keel ctl hosting.database.user.create failed"
  check "the database user $DATABASE_USER turns active" eventually database_user_state_is "$user" active

  as_login <<SQL || fail "the login of $DATABASE could not fill the database"
CREATE TABLE items (id INT PRIMARY KEY, title VARCHAR(190) NOT NULL) CHARACTER SET utf8mb4;
CREATE TABLE audit (id INT AUTO_INCREMENT PRIMARY KEY, item INT NOT NULL);
INSERT INTO items VALUES (1, 'Привет, мир 🚀');
CREATE VIEW item_titles AS SELECT id, title FROM items;
CREATE PROCEDURE item_title(IN wanted INT) SELECT title FROM items WHERE id = wanted;
CREATE TRIGGER items_audit AFTER INSERT ON items FOR EACH ROW INSERT INTO audit (item) VALUES (NEW.id);
INSERT INTO items VALUES (2, 'вторая строка');
SQL
  snapshot >"$WORK/before" || fail "the database could not be read before the copy"
  check "the row keeps its Cyrillic and emoji" grep -qF F09F9A80 "$WORK/before"
  chmod o+x "$HOME_DIR"
  runuser -u "$USER_NAME" -- /bin/sh -c "mkdir -p '$DOC_ROOT' && printf '%s' 'backup-$STAMP' > '$DOC_ROOT/index.php'"
  runuser -u "$USER_NAME" -- /bin/sh -c "cd '$DOC_ROOT' && printf '%s' 'page-$STAMP' > page.html && printf '%s' 'loud-$STAMP' > LOUD.PHTML && printf '%s' 'old-$STAMP' > old.php5 && chmod 0755 . && chmod 0644 index.php page.html LOUD.PHTML old.php5"
  runuser -u "$USER_NAME" -- /bin/sh -c "mkdir -p '$PHP_ROOT' && printf '%s' '<?php echo \"sum-\" . ($STAMP + 1);' > '$PHP_ROOT/run.php' && chmod 0755 '$PHP_ROOT' && chmod 0644 '$PHP_ROOT/run.php'"
  install -d -m 0755 "$LINK_TARGET"
  printf '%s' "link-$STAMP" >"$LINK_TARGET/page.html"
  chmod 0644 "$LINK_TARGET/page.html"
  runuser -u "$USER_NAME" -- /bin/sh -c "cd '$HOME_DIR' && { [ ! -d '$LINK_DOMAIN' ] || rmdir '$LINK_DOMAIN'; } && ln -s '$LINK_TARGET' '$LINK_DOMAIN'" || fail "the directory of $LINK_DOMAIN could not be made a link"
  runuser -u "$USER_NAME" -- /bin/sh -c "mkdir -p '$OWN_TARGET' && printf '%s' 'own-$STAMP' > '$OWN_TARGET/page.html' && chmod 0755 '$OWN_TARGET' && chmod 0644 '$OWN_TARGET/page.html' && cd '$HOME_DIR' && { [ ! -d '$OWN_DOMAIN' ] || rmdir '$OWN_DOMAIN'; } && ln -s '$OWN_TARGET' '$OWN_DOMAIN'" || fail "the directory of $OWN_DOMAIN could not be made a link"

  say "--- a copy of the site on $(keel --version)"
  task=$(call hosting.backup.create "site=$site" | field data.task.id) || fail "keel ctl hosting.backup.create failed"
  check "the backup task is done" eventually task_done "$task"
  copy=$(backup_state "$task" id) || fail "the backup task names no copy"
  check "the copy is ready" test "$(backup_state "$task" state)" = active
  check "the copy carries the dump of $DATABASE" archive_lists "$copy" "databases/$DATABASE.sql"
}

damage_and_return() {
  local version=$1 task

  say "--- the return of the copy on $version"
  as_login <<SQL || fail "the database could not be damaged"
UPDATE items SET title = 'broken' WHERE id = 1;
DELETE FROM items WHERE id = 2;
DROP TRIGGER items_audit;
DROP PROCEDURE item_title;
DROP VIEW item_titles;
SQL
  runuser -u "$USER_NAME" -- /bin/sh -c "printf '%s' defaced > '$DOC_ROOT/index.php'"
  task=$(call hosting.backup.restore "id=$copy" | field data.task.id) || fail "keel ctl hosting.backup.restore failed"
  if eventually task_done "$task"; then
    check "the restore task is done" true
  else
    call task.get "id=$task" | hide_keys || true
    fail "the restore task is not done"
  fi
  check "the file of the site is back" restored_index
  check "the login reads the table" login_reads_table
  check "the login reads the view" login_reads_view
  check "the login calls the procedure" login_calls_procedure
  check "the rows and objects equal the ones of the copy" same_as_the_copy
  check "the trigger fires" trigger_fires
  say "  definers: $(sql "SELECT DEFINER FROM information_schema.VIEWS WHERE TABLE_SCHEMA = '$DATABASE' UNION SELECT DEFINER FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = '$DATABASE' UNION SELECT DEFINER FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = '$DATABASE'" | paste -sd' ' -)"
  if newer_than_060 "$version"; then
    check "the account keel.definer.$DATABASE exists and is locked" definer_locked
  fi
}

sites_serve_their_own() {
  say "--- what the sites serve on $1"
  check "page.html of $DOMAIN answers 200 with its text" eventually shows "$DOMAIN" /page.html "page-$STAMP"
  check "index.php of $DOMAIN answers 404 without its text" eventually refuses "$DOMAIN" /index.php 404 "backup-$STAMP"
  check "LOUD.PHTML of $DOMAIN answers 404 without its text" refuses "$DOMAIN" /LOUD.PHTML 404 "loud-$STAMP"
  check "old.php5 of $DOMAIN answers 404 without its text" refuses "$DOMAIN" /old.php5 404 "old-$STAMP"
  check "run.php of $PHP_DOMAIN is executed, not sent as text" eventually shows "$PHP_DOMAIN" /run.php "sum-$((STAMP + 1))"
  check "page.html of $LINK_DOMAIN, linked to a directory of another owner, is refused" eventually refuses "$LINK_DOMAIN" /page.html '403|404' "link-$STAMP"
  check "page.html of $OWN_DOMAIN, linked to a directory of its owner, answers 200 with its text" eventually shows "$OWN_DOMAIN" /page.html "own-$STAMP"
  check "nginx accepts the configuration" nginx -t
}

restart_service() {
  say "--- the restart of keel.service"
  systemctl restart keel.service || fail "keel.service did not restart"
  eventually answers_200 /readyz || fail "keel.service did not answer /readyz after the restart"
}

switched_to() {
  [ "$(readlink -f /opt/keel/bin/current)" = "/opt/keel/versions/$1/keel" ] && answers_200 /readyz && [ "$(running_version)" = "$1" ]
}

update_to() {
  local version=$1 available state
  say "--- the update to $version"
  runuser -u keel -- keel update check --out json >"$WORK/check.json" || fail "keel update check failed: $(cat "$WORK/check.json")"
  available=$(field data.available <"$WORK/check.json") || fail "keel update check names no available version: $(cat "$WORK/check.json")"
  [ "$available" = "$version" ] || fail "the head of the stable channel offers $available, not $version: publish $version to the channel or change TARGET"
  runuser -u keel -- keel update apply --wait --out json >"$WORK/apply.json" || fail "keel update apply --wait failed: $(cat "$WORK/apply.json")"
  state=$(field data.state <"$WORK/apply.json") || fail "keel update apply names no state: $(cat "$WORK/apply.json")"
  check "the update task ends done" test "$state" = done
  WAIT=180 eventually switched_to "$version" || fail "the service did not come up as $version"
  check "keel-update.service did not fail" test "$(systemctl is-failed keel-update.service || true)" != failed
}

trap finish EXIT
[ "$(id -u)" -eq 0 ] || fail "run as root"
site=
copy=

case ${1:-} in
  fresh)
    target=${2:?the version}
    prepare_tools
    install_and_check dns,panel "$target"
    seed_and_copy
    sites_serve_their_own "$target"
    damage_and_return "$target"
    sites_serve_their_own "$target"
    say "--- hack/panel-vm.sh backup"
    check "hack/panel-vm.sh backup passes" bash "$here/panel-vm.sh" backup
    ;;
  update)
    from=${2:?the version to update from}
    target=${3:?the version to update to}
    prepare_tools
    install_and_check dns,panel "$from"
    seed_and_copy
    if older_than_062 "$from"; then
      check "index.php of $DOMAIN is served as text on $from" eventually shows "$DOMAIN" /index.php "backup-$STAMP"
      check "page.html of $LINK_DOMAIN is served on $from" eventually shows "$LINK_DOMAIN" /page.html "link-$STAMP"
    fi
    update_to "$target"
    installation_checks "$target" dns,panel
    sites_serve_their_own "$target"
    restart_service
    sites_serve_their_own "$target"
    damage_and_return "$target"
    sites_serve_their_own "$target"
    ;;
  dns)
    target=${2:?the version}
    prepare_tools
    install_and_check dns "$target"
    ;;
  *) fail "usage: check-install-inside.sh fresh <version> | update <from> <version> | dns <version>" ;;
esac
