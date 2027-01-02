#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<TEXT
usage: server.sh <prepare|key|seed|journal> [panel|dns]

Runs as root inside the throwaway Debian 13 machine of the walk stand. bin/ beside it holds the keel
binary, built with panel and dns, and the deploy directory of the release; run.sh puts them there.

prepare <product>: installs the product on every address; panel comes with dns, which its mail
domains need to prove whose a name is.
key: prints the setup key of an installation without an administrator.
seed <product>: creates the administrator with \$STAND_PASSWORD, a reseller, two users and the data
the screens show. A function the machine cannot serve is named in a line "seed skipped".
journal: prints the journal of the panel.
TEXT
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  prepare|seed) case "${2:-}" in panel|dns) ;; *) usage >&2; exit 2 ;; esac ;;
  key|journal) ;;
  *) usage >&2; exit 2 ;;
esac

# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
ROOT_ACCOUNT=00000000000000000000000000
ACME_NOWHERE=https://127.0.0.1:9/directory
ALICE_ID=

stage() { printf '==> stand: %s\n' "$1"; }

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json); }
answers() { ctl keel.product.list | jq -e 'has("data")' >/dev/null; }

call() {
  local answer
  if ! answer=$(ctl "$@"); then
    printf 'seed: %s failed: %s\n' "$1" "${answer:0:600}" >&2
    return 1
  fi
  printf '%s\n' "$answer"
}

quiet() { call "$@" >/dev/null; }
id_of() { call "$@" | jq -er .data.id; }

skipped() {
  local reason
  reason=$(jq -c .error <<<"$2" 2>/dev/null) || reason=$(tr '\n' ' ' <<<"$2")
  printf '==> stand: seed skipped: %s: %s\n' "$1" "${reason:0:400}"
}

optional() {
  local answer
  answer=$(ctl "$@" 2>&1) || skipped "$1" "$answer"
}

task_is_over() {
  case $(ctl task.get "id=$1" | jq -r .data.state) in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}

task_of() {
  local wanted=$1 answer task state
  shift
  if ! answer=$(ctl "$@" 2>&1); then
    skipped "$1" "$answer"
    return 0
  fi
  task=$(jq -er .data.task.id <<<"$answer")
  eventually 300 task_is_over "$task"
  state=$(ctl task.get "id=$task" | jq -r .data.state)
  printf 'the task of %s is %s, wanted %s\n' "$1" "$state" "$wanted"
  [ "$state" = "$wanted" ] || skipped "$1" "the task is $state, not $wanted"
}

state_is() {
  [ "$(ctl "$1" "id=$2" | jq -r .data.state)" = "$3" ]
}

listed_as() {
  [ "$(ctl "$1" | jq -r --arg id "$2" '.data.data[] | select(.id == $id) | .state')" = "$3" ]
}

settled() {
  eventually 120 "$@" || skipped "$2" "$3 did not become ${*: -1} within 120 s"
}

install_product() {
  local products=$1
  [ "$1" != panel ] || products=panel,dns
  apt-get update -q
  apt-get install -y -q --no-install-recommends jq curl ca-certificates openssl e2fsprogs
  bash bin/deploy/install.sh --product "$products" --binary "$PWD/bin/keel" --listen 0.0.0.0:1500 --yes
  eventually 90 answers
}

setup_key() {
  local key
  key=$(journalctl -u keel.service --no-pager -o cat | grep -oE '/setup\?key=kok_[0-9a-f]{64}' \
    | tail -n 1 | sed 's/^.*key=//')
  [ -n "$key" ] || return 1
  printf '%s\n' "$key"
}

create_admin() {
  local key
  key=$(setup_key)
  jq -n --arg key "$key" --arg password "$STAND_PASSWORD" \
    '{key: $key, login: "root", password: $password}' \
    | curl -sS -k -H 'Content-Type: application/json' --data-binary @- \
      https://127.0.0.1:1500/api/v1/call/keel.setup.admin \
    | jq -e '.ok' >/dev/null
}

person() {
  local id
  id=$(id_of keel.principal.create "login=$1" "level=$2" "account=$3" "lang=$4")
  quiet auth.password.set "principal=$id" "password=\"$STAND_PASSWORD\""
  printf '%s\n' "$id"
}

seed_people() {
  local root reseller alice bob
  create_admin
  root=$(call keel.principal.list search=root | jq -er '.data.data[] | select(.login == "root") | .id')
  quiet keel.principal.update "id=$root" lang=ru
  reseller=$(id_of keel.account.create kind=reseller)
  alice=$(id_of keel.account.create kind=user "parent=$reseller")
  bob=$(id_of keel.account.create kind=user "parent=$reseller")
  person res1 reseller "$reseller" ru >/dev/null
  ALICE_ID=$(person alice user "$alice" ru)
  person bob user "$bob" ru >/dev/null
  person walk-en admin "$ROOT_ACCOUNT" en >/dev/null
}

seed_platform() {
  local who
  optional settings.set key=auth.shell_url 'value="https://127.0.0.1:1500"'
  for who in root res1 alice; do
    optional auth.token.create --as "$who" name=ci-deploy
  done
  optional auth.assistant.create --as alice name=helper
  optional auth.ip_rule.create action=deny cidr=192.0.2.0/24 level=user "comment=documentation range"
  optional auth.grant.set "principal=$ALICE_ID" key=task.read granted=true
  optional webhook.subscription.set name=ci url=https://hooks-walk.example/keel 'events=["task.done"]'
  optional notify.channel.set kind=email name=ops enabled=true \
    'email={"host":"127.0.0.1","port":25,"security":"none","from":"keel@panel.example","to":"ops@panel.example"}'
  optional settings.brand.set host=brand-walk.example name=Walk hue=150
}

seed_dns() {
  local zone
  zone=$(id_of dns.zone.create --as alice name=shop-walk.example)
  quiet dns.record.create --as alice "zone=$zone" type=A name=www value=192.0.2.10
  optional dns.record.create --as alice "zone=$zone" type=MX name=shop-walk.example. value=mail.shop-walk.example. priority=10
  optional dns.record.create --as alice "zone=$zone" type=TXT name=www "value=v=spf1 -all"
  quiet dns.zone.create --as alice name=cafe-walk.example
  quiet dns.zone.create --as bob name=blog-walk.example
  optional dns.template.create name=web 'records=[{"type":"A","name":"www","value":"192.0.2.10"}]'
  settled state_is dns.zone.get "$zone" active
}

seed_panel() {
  local shop blog site cafe database domain pair
  shop=$(id_of hosting.user.create --as alice name=shop)
  blog=$(id_of hosting.user.create --as bob name=blog)
  settled state_is hosting.user.get "$shop" active
  settled state_is hosting.user.get "$blog" active
  site=$(id_of hosting.site.create --as alice "user=$shop" domain=shop-walk.example)
  cafe=$(id_of hosting.site.create --as alice "user=$shop" domain=cafe-walk.example)
  quiet hosting.site.create --as bob "user=$blog" domain=blog-walk.example
  settled state_is hosting.site.get "$site" active
  settled state_is hosting.site.get "$cafe" active
  database=$(id_of hosting.database.create --as alice name=shop "owner=$shop")
  settled listed_as hosting.database.list "$database" active
  optional hosting.database.user.create --as alice name=shop_app "owner=$shop" \
    "password=\"$STAND_PASSWORD\"" "databases=[\"$database\"]"
  quiet dns.zone.create --as alice name=shop-walk.example
  domain=$(id_of hosting.mail.domain.create --as alice name=shop-walk.example)
  settled listed_as hosting.mail.domain.list "$domain" active
  optional hosting.mail.mailbox.create --as alice "domain=$domain" local=box "password=\"$STAND_PASSWORD\""
  optional hosting.ftp.create --as alice "site=$site" name=deploy "password=\"$STAND_PASSWORD\""
  pair=$(mktemp -d)
  openssl req -x509 -newkey rsa:2048 -nodes -days 90 -subj /CN=shop-walk.example \
    -addext subjectAltName=DNS:shop-walk.example -keyout "$pair/key" -out "$pair/certificate" 2>/dev/null
  optional hosting.certificate.upload --as alice "site=$site" \
    "certificate=$(cat "$pair/certificate")" "key=$(cat "$pair/key")"
  rm -rf "$pair"
  quiet settings.set key=hosting.certificate.directory "value=\"$ACME_NOWHERE\""
  optional hosting.certificate.request --as alice "site=$cafe"
  task_of 'done' hosting.backup.create --as alice "site=$site"
  optional hosting.backup.schedule.create --as alice "site=$site" "schedule=0 3 * * *" keep=3
  optional backup.storage.create name=offsite endpoint=https://127.0.0.1:9 bucket=walk \
    accessKey=walk "secretKey=\"$STAND_PASSWORD\""
}

seed_tasks() {
  local dumps=/var/lib/keel/backups
  [ -d "$dumps" ] || install -d -o keel -g keel -m 0750 "$dumps"
  chattr +i "$dumps"
  task_of 'failed' backup.create
  chattr -i "$dumps"
  task_of 'done' backup.create
  optional cron.job.run id=notify.problems.poll
}

case $1 in
  prepare)
    set -e
    stage "installing $2"
    install_product "$2"
    ;;
  key) setup_key ;;
  seed)
    set -e
    stage 'creating the people'
    seed_people
    stage "filling $2"
    "seed_$2"
    stage 'filling the platform'
    seed_platform
    stage 'running the tasks'
    seed_tasks
    ;;
  journal) journalctl --no-pager -b -u keel.service -u keel-privileged.service ;;
esac
