# shellcheck shell=bash
# shellcheck disable=SC2034
ADMIN='admin'
RESELLER='reseller'
CLIENT='client'
GONE='gone'
FTP_CLIENT=hp_files
FTP_GONE=hp_gonefiles
DB=hp_shop_data
DB_USER=hp_shop_app
PG=stand_pg
ZONE=zone.test
RECORD_A=192.0.2.10
RECORD_TXT='kept over the update'
KEPT='row kept over the update'
STATIC_PAGE='static page made on the stable release'
# shellcheck disable=SC2034
APP_PAGE='app 42'
FORWARD_TO=http://elsewhere.test/moved
GONE_PAGE='page of a suspended client'
declare -A PASSWORD ID SITE HOME_OF

secret() {
  local value
  value=Kx-$(openssl rand -hex 16) || return 1
  printf '%s\n' "$value" >>work/secrets
  PASSWORD[$1]=$value
}

made() {
  local answer
  answer=$(ctl "$@") || true
  printf 'keel ctl %s: %s\n' "$1" "$answer" >&2
  jq -er '.data.id' <<<"$answer"
}

state_is() {
  local answer
  answer=$(ctl "$1" pageSize=100) || true
  printf '%s: %s\n' "$1" "$answer"
  jq -e --arg id "$2" --arg state "${3:-active}" \
    '.data.data | any(.id == $id and .state == $state)' <<<"$answer"
}
becomes_active() { eventually 180 state_is "$1" "$2"; }

signs_in() {
  local login=$1 jar=$2 answer
  rm -f "$jar"
  answer=$(jq -cn --arg login "$login" --arg password "${PASSWORD[$login]}" '{$login, $password}' \
    | calls "$jar" auth.login) || true
  printf 'auth.login of %s: %s\n' "$login" "$answer"
  jq -e '.ok == true and .data.state == "authenticated"' <<<"$answer" || return 1
  awk -F'\t' '$6 ~ /keel_session/ { print $7 }' "$jar" >>work/secrets
}

has_an_administrator() {
  local key answer
  key=$(journalctl -u keel.service --no-pager -o cat | grep -oE '/setup\?key=kok_[0-9a-f]{64}' \
    | tail -n 1 | sed 's/^.*key=//') || return 1
  printf '%s\n' "$key" >>work/secrets
  secret "$ADMIN" || return 1
  answer=$(jq -cn --arg key "$key" --arg login "$ADMIN" --arg password "${PASSWORD[$ADMIN]}" \
    '{$key, $login, $password}' | calls work/setup.jar keel.setup.admin) || true
  printf 'keel.setup.admin: %s\n' "$answer"
  jq -e '.ok == true' <<<"$answer"
}

person() {
  local login=$1 level=$2 account=$3 id
  secret "$login" || return 1
  id=$(made keel.principal.create "login=$login" "level=$level" "account=$account") || return 1
  ctl auth.password.set "principal=$id" "password=${PASSWORD[$login]}" | jq -e '.ok == true' \
    && signs_in "$login" "work/$login.jar"
}

has_the_people() {
  ID[account:reseller]=$(made keel.account.create kind=reseller) || return 1
  ID[account:client]=$(made keel.account.create kind=user "parent=${ID[account:reseller]}") || return 1
  ID[account:gone]=$(made keel.account.create kind=user "parent=${ID[account:reseller]}") || return 1
  signs_in "$ADMIN" "work/$ADMIN.jar" && person "$RESELLER" reseller "${ID[account:reseller]}" \
    && person "$CLIENT" user "${ID[account:client]}" && person "$GONE" user "${ID[account:gone]}"
}

hosting_user() {
  local name=$1 id
  id=$(made hosting.user.create "name=$name" "account=$2") || return 1
  becomes_active hosting.user.list "$id" || return 1
  ID[user:$name]=$id
  HOME_OF[$name]=$(getent passwd "hp_$name" | cut -d: -f6)
  [ -n "${HOME_OF[$name]}" ] || return 1
  stat -c 'the home %n has mode %a %U:%G' "${HOME_OF[$name]}"
  chmod o+x "${HOME_OF[$name]}"
}

site() {
  local domain=$1 user=$2 root
  shift 2
  SITE[$domain]=$(made hosting.site.create "user=${ID[user:$user]}" "domain=$domain" "$@") || return 1
  becomes_active hosting.site.list "${SITE[$domain]}" || return 1
  root=$(ctl hosting.site.list pageSize=100 \
    | jq -er --arg id "${SITE[$domain]}" '.data.data[] | select(.id == $id) | .root') || return 1
  ID[root:$domain]=${HOME_OF[$user]}/$root
}

writes() {
  local user=$1 file=$2 text=$3
  runuser -u "hp_$user" -- mkdir -p "${file%/*}" \
    && printf '%s\n' "$text" | runuser -u "hp_$user" -- tee "$file" >/dev/null
}

forwards_by_its_configuration() {
  local answer
  answer=$(ctl hosting.site.config.set "id=${SITE[go.test]}" "server=return 301 $FORWARD_TO\$request_uri;") || true
  printf 'hosting.site.config.set: %s\n' "$answer"
  jq -e '.ok == true' <<<"$answer" && becomes_active hosting.site.list "${SITE[go.test]}"
}

has_the_sites() {
  local php
  php=$(find /etc/php -mindepth 1 -maxdepth 1 -name '[0-9]*' -printf '%f\n' | sort -V | tail -n 1)
  hosting_user shop "${ID[account:client]}" && hosting_user gone "${ID[account:gone]}" \
    && site static.test shop \
    && site app.test shop "php=\"$php\"" 'aliases=["www.app.test"]' \
    && site go.test shop \
    && site gone.test gone \
    && writes shop "${ID[root:static.test]}/index.html" "$STATIC_PAGE" \
    && writes shop "${ID[root:app.test]}/index.php" '<?php echo "app " . 6 * 7, "\n";' \
    && writes gone "${ID[root:gone.test]}/index.html" "$GONE_PAGE" \
    && forwards_by_its_configuration
}

has_the_certificate() {
  local id
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=static.test \
    -addext 'subjectAltName=DNS:static.test' -keyout work/static.key -out work/static.crt || return 1
  id=$(made hosting.certificate.upload "site=${SITE[static.test]}" "certificate=$(cat work/static.crt)" \
    "key=$(cat work/static.key)") || return 1
  becomes_active hosting.certificate.list "$id"
}

as_db_user() { MYSQL_PWD=${PASSWORD[$DB_USER]} mariadb -u "$DB_USER" -N -B "$DB" -e "$1"; }
as_pg_user() { PGPASSWORD=${PASSWORD[$PG]} psql -h 127.0.0.1 -U "$PG" -d "$PG" -v ON_ERROR_STOP=1 -qAtc "$1"; }

has_the_mariadb_database() {
  local database login
  secret "$DB_USER" || return 1
  database=$(made hosting.database.create "name=$DB") || return 1
  becomes_active hosting.database.list "$database" || return 1
  login=$(made hosting.database.user.create "name=$DB_USER" "password=${PASSWORD[$DB_USER]}" \
    "databases=[\"$database\"]") || return 1
  becomes_active hosting.database.user.list "$login" || return 1
  as_db_user "CREATE TABLE kept (v text); INSERT INTO kept VALUES ('$KEPT')"
}

has_the_postgresql_database() {
  secret "$PG" || return 1
  (cd /tmp && printf "CREATE ROLE %s LOGIN PASSWORD '%s';\nCREATE DATABASE %s OWNER %s;\n" \
    "$PG" "${PASSWORD[$PG]}" "$PG" "$PG" | runuser -u postgres -- psql -v ON_ERROR_STOP=1 -q) || return 1
  as_pg_user "CREATE TABLE kept (v text); INSERT INTO kept VALUES ('$KEPT')"
}

has_the_ftp_accounts() {
  local id
  secret "$FTP_CLIENT" && secret "$FTP_GONE" || return 1
  id=$(made hosting.ftp.create "site=${SITE[static.test]}" name=files "password=${PASSWORD[$FTP_CLIENT]}") \
    || return 1
  becomes_active hosting.ftp.list "$id" || return 1
  id=$(made hosting.ftp.create "site=${SITE[gone.test]}" name=gonefiles "password=${PASSWORD[$FTP_GONE]}") \
    || return 1
  becomes_active hosting.ftp.list "$id"
}

has_the_zone() {
  ID[zone]=$(made dns.zone.create "name=$ZONE" "account=${ID[account:client]}") || return 1
  becomes_active dns.zone.list "${ID[zone]}" || return 1
  made dns.record.create "zone=${ID[zone]}" type=A name=www "value=$RECORD_A" \
    && made dns.record.create "zone=${ID[zone]}" type=TXT name=note "value=$RECORD_TXT"
}

has_the_site_backup() {
  local answer task
  made hosting.backup.schedule.create "site=${SITE[static.test]}" 'schedule=0 3 29 2 *' keep=3 || return 1
  answer=$(ctl hosting.backup.create "site=${SITE[static.test]}") || true
  printf 'hosting.backup.create: %s\n' "$answer"
  task=$(jq -er '.data.task.id' <<<"$answer") || return 1
  eventually 300 task_ends_well "$task" || return 1
  ID[backup]=$(ctl hosting.backup.list pageSize=100 | jq -er --arg site "${SITE[static.test]}" \
    '.data.data[] | select(.siteId == $site and .state == "active") | .id')
}

suspends_the_client() {
  local answer
  answer=$(ctl keel.account.suspend "id=${ID[account:gone]}") || true
  printf 'keel.account.suspend: %s\n' "$answer"
  jq -e '.ok == true' <<<"$answer" && eventually 120 site_answers gone.test 403 \
    && eventually 120 ftp_refuses "$FTP_GONE"
}

seeds() {
  must S1 "the setup link makes the administrator" has_an_administrator || return 1
  must S2 "a reseller with two clients, each signed in" has_the_people || return 1
  must S3 "a plain site, one with PHP and an alias, a forwarding one and one of the second client" \
    has_the_sites || return 1
  must S4 "a self-signed certificate on the plain site" has_the_certificate || return 1
  must S5 "a MariaDB database with a user and data" has_the_mariadb_database || return 1
  must S6 "a PostgreSQL database of the server with a role and data" has_the_postgresql_database || return 1
  must S7 "an FTP account for each client" has_the_ftp_accounts || return 1
  must S8 "a DNS zone with records" has_the_zone || return 1
  must S9 "a backup schedule and a backup of the plain site" has_the_site_backup || return 1
  must S10 "the second client is suspended: its site answers 403, its FTP account is refused" \
    suspends_the_client || return 1
}
