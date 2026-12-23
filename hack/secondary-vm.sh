#!/usr/bin/env bash
set -euo pipefail

ETC=/etc/keel
LIB=/var/lib/keel
CONFIG=$ETC/config.yaml
CERT=$LIB/tls/cert.pem
KEEL=/opt/keel/bin/current
UNIT=keel.service
AGENT_UNIT=keel-privileged.service
NAMED_UNIT=named.service
ZONES_DIR=/etc/bind/zones
INCLUDE_DIR=/etc/bind/keel
INDEX=$INCLUDE_DIR/keel-dns-zones.conf
NAMED_LOCAL=/etc/bind/named.conf.local
INCLUDE_LINE="include \"$INDEX\";"
WWW=/var/www
ANCHORS=/usr/local/share/ca-certificates
HOSTS=/etc/hosts
HOSTS_MARK='# keel-secondary-vm'
STATE=/root/keel-secondary-vm.state
KEYCOPY=/root/keel-secondary-vm.key
WATCH=/root/keel-secondary-vm.watch
PORT=${KEEL_SECONDARY_VM_PORT:-1500}
WAIT=${KEEL_SECONDARY_VM_WAIT:-180}
STAMP=$(date +%s)
DKIM="v=DKIM1 k=rsa p=$(printf 'MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQC%.0s' 1 2 3 4 5 6 7 8 9 10)"
HOSTS_ADDED=no

usage() {
  cat <<EOF
usage: hack/secondary-vm.sh install primary <keel binary or tar.zst> <address>
       hack/secondary-vm.sh install secondary <keel binary or tar.zst> <address>
       hack/secondary-vm.sh trust <primary url> <primary certificate>
       hack/secondary-vm.sh code
       hack/secondary-vm.sh pair <primary url> <pair code>
       hack/secondary-vm.sh secondary <secondary address> <secondary instance>
       hack/secondary-vm.sh primary <name server> <zone>=<serial> <zone>=<serial> <zone>=<serial>
       hack/secondary-vm.sh change
       hack/secondary-vm.sh changed <zone> <serial> <epoch>
       hack/secondary-vm.sh refused <other address>
       hack/secondary-vm.sh conflict [<zone>]
       hack/secondary-vm.sh conflicted <zone> <serial>
       hack/secondary-vm.sh suspend
       hack/secondary-vm.sh suspended <zone>
       hack/secondary-vm.sh resume
       hack/secondary-vm.sh resumed <zone> <serial>
       hack/secondary-vm.sh watch
       hack/secondary-vm.sh rotate
       hack/secondary-vm.sh rotated
       hack/secondary-vm.sh delete
       hack/secondary-vm.sh deleted
       hack/secondary-vm.sh cleanup

Proves the "Done when" of step 11e of docs/plan.md on two virtual machines, the
primary running dns and panel and the secondary running dns, each run as root
from a checkout of the repository. Each step prints the command of the next one
with the values it carries over; the state a machine keeps between its own
steps is $STATE, which never holds a pair code or a key.

"install" on the primary installs bind9 with its tools, nginx and php-fpm,
includes $INDEX from $NAMED_LOCAL and runs deploy/install.sh --product
dns,panel --listen <address>:$PORT --binary <archive> --yes; on the secondary
it installs bind9 and runs --product dns the same way. Both give the
installation the public address https://<address>:$PORT, which the pairing
sends the neighbour. On a machine where keel is installed and answering, install
installs nothing and says so, and only finds the products enabled and the
public address set.

"trust" runs on the secondary with the address and the certificate ($CERT) of
the primary: it adds the certificate to the trust store of the system under
$ANCHORS, finds the primary's /readyz and handshake answering over TLS, and
restarts $UNIT.

"code" on the primary creates a zone with A, AAAA, MX and TXT records, one of
them a DKIM key longer than 255 octets, a hosting user with a site that has a
zone, and a zone of an account of its own that "suspend" suspends. It finds the
three zones active and answered by named, and prints the command "pair" with
the code of dns.secondary.pair_code.

"pair" on the secondary pairs by that code with peer.create and prints the
command "secondary".

"secondary" on the primary finds the link of the secondary and proves the
resolution of a name server: it puts the name into $HOSTS for the time of the
call, since the call asks the resolver of the system, creates the server with no
addresses and finds the address the name resolves to, then deletes that server.
It then creates the server with the address given with dns.secondary.create,
finds the NS records of the three zones naming it, a transfer with the key of
the server accepted and the serials of the zones, and prints the command
"primary". A resolver that does not read $HOSTS makes the proof print "skipped"
and the reason.

"primary" on the secondary creates the primary from the link with
dns.primary.create, syncs it with dns.primary.sync and finds the three zones
active replicas answered authoritatively by the local named with the serials of
the primary, the records of the first zone, the long TXT, and the NS records
carrying the name server of the secondary.

"change" on the primary adds a record to the first zone, finds the new serial
served and prints the command "changed", which on the secondary waits up to 10
seconds for that serial, which only a signed NOTIFY gives within the time, and
prints how many seconds after the change it arrived. Run it as soon as "change"
has printed it: the clocks of the two machines must agree, and a serial found
there already after 10 seconds cannot be timed.

"refused" runs on each machine with the address of the other: a transfer of
the zones without the key refused by the local named and by the other one, and a
recursive query refused by the other one. An address inside a network of this
machine is skipped for the recursive query, since named admits its local
networks.

"conflict" on the secondary creates a local zone with a record that the primary
does not hold and prints "conflict <zone>" for the primary, which creates the
same zone and prints "conflicted": the secondary then finds the replica held
and the local zone still answering, deletes the local zone and finds the replica
active with the serial of the primary.

"suspend" on the primary suspends the account of the third zone, "suspended" on
the secondary finds its replica removed and the other zones answering, "resume"
resumes the account, "resumed" finds the replica active again with the serial of
the primary.

"watch" on the secondary starts a loop of authoritative queries for the zones,
"rotate" on the primary calls dns.secondary.rotate and finds the old key refused
and the new one accepted, and "rotated" on the secondary waits for the new key
to reach it, stops the loop and finds not one answer missed; "change" and
"changed" then prove a transfer under the new key.

"delete" on the primary calls dns.secondary.delete and finds the old key
refused and the NS records of the zones without the secondary. "deleted" on the
secondary finds the problem dns.primary.failed raised and the replicas still
answering, calls dns.primary.delete and finds the replicas, the file of the
primary and its include gone.

"cleanup" on each machine deletes what this script created there: the server,
the primary, the zones, the accounts with the site, the link, the line in $HOSTS
and its own files. Zones and accounts carry the stamp of the run that created
them, so another run does not collide.
EOF
}

say() {
  printf '%s\n' "$*"
}

fail() {
  say "secondary-vm.sh: $1" >&2
  exit 1
}

failures=0

check() {
  local name=$1
  shift
  if "$@"; then
    say "ok: $name"
  else
    say "FAILED: $name"
    failures=$((failures + 1))
  fi
}

finish() {
  [ "$failures" -eq 0 ] || fail "$failures check(s) failed"
  say "$1"
}

leave() {
  rm -f "$KEYCOPY"
  if [ "$HOSTS_ADDED" = yes ]; then
    drop_hosts_line
  fi
}

trap leave EXIT

need_root() {
  [ "$(id -u)" -eq 0 ] || fail "run as root"
}

need_keel() {
  need_root
  [ -x "$KEEL" ] || fail "$KEEL is not the installed binary; run install first"
  systemctl is-active --quiet "$UNIT" || fail "$UNIT is not running"
}

remember() {
  local key=$1 value=$2
  touch "$STATE"
  chmod 0600 "$STATE"
  grep -v "^$key=" "$STATE" >"$STATE.new" || true
  printf '%s=%s\n' "$key" "$value" >>"$STATE.new"
  mv "$STATE.new" "$STATE"
}

forget() {
  [ -f "$STATE" ] || return 0
  grep -v "^$1=" "$STATE" >"$STATE.new" || true
  mv "$STATE.new" "$STATE"
}

recall() {
  local value
  value=$(sed -n "s/^$1=//p" "$STATE" 2>/dev/null | tail -n 1)
  [ -n "$value" ] || fail "$STATE holds no $1; run the earlier steps on this machine first"
  printf '%s\n' "$value"
}

recall_or() {
  local value
  value=$(sed -n "s/^$1=//p" "$STATE" 2>/dev/null | tail -n 1)
  printf '%s\n' "${value:-$2}"
}

role_is() {
  [ "$(recall role)" = "$1" ] || fail "this step runs on the $1"
}

as_keel() {
  runuser -u keel -- "$KEEL" --config "$CONFIG" "$@"
}

field() {
  python3 -c '
import json, sys
doc = json.load(sys.stdin)
value = doc
for key in sys.argv[1].split("."):
    value = value[int(key)] if isinstance(value, list) else value[key]
print(value)
' "$1"
}

json_holds() {
  python3 -c '
import json, sys
doc = json.loads(sys.argv[1])
assert eval(sys.argv[2]), doc
' "$1" "$2"
}

call() {
  local out
  out=$(as_keel ctl "$@" --out json) || {
    say "  keel ctl $1 answered: $out" >&2
    return 1
  }
  printf '%s\n' "$out"
}

called() {
  call "$@" >/dev/null
}

eventually_every() {
  local every=$1 waited=0
  shift
  while [ "$waited" -lt "$WAIT" ]; do
    if "$@" 2>/dev/null; then
      return 0
    fi
    sleep "$every"
    waited=$((waited + every))
  done
  "$@"
}

eventually() {
  local waited=0
  while [ "$waited" -lt "$((WAIT * 4))" ]; do
    if "$@" 2>/dev/null; then
      return 0
    fi
    sleep 0.25
    waited=$((waited + 1))
  done
  "$@"
}

lower() {
  tr '[:upper:]' '[:lower:]' <<<"$1"
}

row() {
  local function=$1 search=$2 key=$3 match=$4 wanted=$5 out
  if [ -n "$search" ]; then
    out=$(call "$function" "search=\"$search\"" pageSize=100) || return 1
  else
    out=$(call "$function" pageSize=100) || return 1
  fi
  python3 -c '
import json, sys
rows = json.loads(sys.argv[1])["data"]["data"]
key, match, wanted = sys.argv[2:5]
for item in rows:
    if str(item[key]) == match:
        print(item[wanted])
        sys.exit(0)
sys.exit(1)
' "$out" "$key" "$match" "$wanted"
}

exists() {
  call "$1" "id=$2" >/dev/null 2>&1
}

listen_of() {
  local listen
  listen=$(sed -nE 's/^listen:[[:space:]]*"?([^"]+)"?[[:space:]]*$/\1/p' "$CONFIG" | head -n 1)
  printf '%s\n' "${listen:-127.0.0.1:1500}"
}

ready() {
  curl -sf --cacert "$CERT" "https://$(listen_of)/readyz" >/dev/null 2>&1
}

names_address() {
  openssl x509 -in "$CERT" -noout -ext subjectAltName 2>/dev/null | grep -F "IP Address:$1" >/dev/null
}

installed_and_answering() {
  [ -x "$KEEL" ] && systemctl is-active --quiet "$UNIT" && ready
}

product_enabled() {
  as_keel product list | awk -F'\t' -v id="$1" '$1 == id && $2 == "enabled" { found = 1 } END { exit !found }'
}

public_address_is() {
  local actual
  actual=$(call settings.get key=auth.shell_url | field data.value) || return 1
  if [ "$actual" != "$1" ]; then
    say "  auth.shell_url is '$actual', expected '$1'"
    return 1
  fi
}

install_bind() {
  install -d -m 0755 -o root -g bind "$ZONES_DIR" "$INCLUDE_DIR"
  [ -e "$INDEX" ] || install -m 0644 -o root -g root /dev/null "$INDEX"
  grep -qxF "$INCLUDE_LINE" "$NAMED_LOCAL" || printf '%s\n' "$INCLUDE_LINE" >>"$NAMED_LOCAL"
  local out
  out=$(named-checkconf -z 2>&1) || fail "named-checkconf -z refuses the configuration with $INDEX included: $out"
  systemctl enable --now "$NAMED_UNIT"
  systemctl reload "$NAMED_UNIT"
}

install_keel() {
  local role=${1:-} archive=${2:-} address=${3:-} products
  local packages=(bind9 bind9-utils bind9-dnsutils curl python3 openssl ca-certificates iproute2)
  case "$role" in
    primary) products=dns,panel ;;
    secondary) products=dns ;;
    *) usage >&2; fail "install takes primary or secondary" ;;
  esac
  [ -n "$archive" ] && [ -n "$address" ] || { usage >&2; fail "the archive and the address are required"; }
  [[ $address =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "the address must be the IPv4 address the other machine reaches, not \"$address\""
  need_root
  local held
  held=$(recall_or role "$role")
  [ "$held" = "$role" ] || fail "this machine was set up as the $held by an earlier run; run cleanup first"
  local url="https://$address:$PORT"
  if installed_and_answering; then
    say "keel is already installed and answers on this machine: install installs nothing and only checks its products and its public address"
  else
    [ -f "$archive" ] || fail "$archive is not a file"
    archive=$(realpath -- "$archive")
    cd "$(dirname "$0")/.."
    [ -f deploy/install.sh ] || fail "deploy/install.sh is missing; run from a checkout of the repository"
    if [ "$role" = primary ]; then
      packages+=(nginx php-fpm)
    fi
    DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends "${packages[@]}"
    install_bind
    install -d -m 0755 -o root -g root "$WWW"
    local log
    log=$(mktemp)
    if ! bash deploy/install.sh --product "$products" --listen "$address:$PORT" --binary "$archive" --yes 2>&1 | tee "$log"; then
      fail "deploy/install.sh failed; its output is in $log"
    fi
    check "$UNIT is active" systemctl is-active --quiet "$UNIT"
    check "$AGENT_UNIT is active" systemctl is-active --quiet "$AGENT_UNIT"
    check "keel ctl settings.set gives the installation its public address $url" called settings.set key=auth.shell_url "value=\"$url\""
  fi
  check "$NAMED_UNIT is active" systemctl is-active --quiet "$NAMED_UNIT"
  check "the generated certificate names $address" names_address "$address"
  local product
  for product in ${products//,/ }; do
    check "keel product list shows $product enabled" product_enabled "$product"
  done
  check "the public address of the installation is $url" public_address_is "$url"
  remember role "$role"
  remember url "$url"
  remember address "$address"
  if [ "$role" = primary ]; then
    finish "keel is installed with $products at $url; copy $CERT to the secondary and run there: hack/secondary-vm.sh trust $url <that file>"
  else
    finish "keel is installed with $products at $url; copy the certificate $CERT of the primary here and run: hack/secondary-vm.sh trust <primary url> <that file>"
  fi
}

handshake_answers() {
  local url=$1
  curl -sf "$url/api/v1/instance" | python3 -c '
import json, sys
doc = json.load(sys.stdin)
assert doc["publicKey"].startswith("ed25519:") and "peers" in doc["features"], doc
print("  " + doc["instanceId"] + " offers " + ",".join(doc["products"]))
'
}

trust() {
  local url=${1:-} certificate=${2:-}
  [ -n "$url" ] && [ -n "$certificate" ] || { usage >&2; fail "the primary's url and certificate are required"; }
  [ -f "$certificate" ] || fail "$certificate is not a file"
  need_keel
  role_is secondary
  local host anchor
  host=${url#https://}
  host=${host%%/*}
  host=${host//[^0-9A-Za-z.-]/-}
  anchor="$ANCHORS/keel-peer-$host.crt"
  openssl x509 -in "$certificate" -noout >/dev/null 2>&1 || fail "$certificate is not a PEM certificate"
  install -m 0644 -o root -g root "$certificate" "$anchor"
  update-ca-certificates >/dev/null
  check "the primary's /readyz answers over TLS through the trust store of the system" curl -sf "$url/readyz" -o /dev/null
  check "the primary's handshake answers with its instance key" handshake_answers "$url"
  systemctl restart "$UNIT"
  check "$UNIT answers /readyz again after the restart" eventually ready
  finish "this machine trusts $url through $anchor"
}

authoritative() {
  dig @"${2:-127.0.0.1}" "$1" SOA +norecurse +time=1 +tries=1 2>/dev/null | grep -E '^;; flags: [a-z ]*\baa\b' >/dev/null
}

not_authoritative() {
  ! authoritative "$@"
}

serial_of() {
  dig @"${2:-127.0.0.1}" "$1" SOA +norecurse +short +time=2 +tries=1 2>/dev/null | awk 'NR == 1 { print $3 }'
}

serial_is() {
  [ "$(serial_of "$1")" = "$2" ]
}

serial_changed() {
  local now
  now=$(serial_of "$1")
  [ -n "$now" ] && [ "$now" != "$2" ]
}

has_ns() {
  dig @127.0.0.1 "$1" NS +norecurse +short +time=2 +tries=1 2>/dev/null | grep -qixF "$2."
}

lacks_ns() {
  [ -n "$(serial_of "$1")" ] && ! has_ns "$1" "$2"
}

zone_state() {
  row dns.zone.list "$1" name "$1" state 2>/dev/null
}

zone_active() {
  [ "$(zone_state "$1")" = active ]
}

zone_gone() {
  ! row dns.zone.list "$1" name "$1" id >/dev/null 2>&1
}

stable_serial() {
  local zone=$1 waited=0 first second
  while [ "$waited" -lt "$WAIT" ]; do
    first=$(serial_of "$zone")
    sleep 3
    second=$(serial_of "$zone")
    if [ -n "$first" ] && [ "$first" = "$second" ] && zone_active "$zone"; then
      printf '%s\n' "$first"
      return 0
    fi
    waited=$((waited + 3))
  done
  return 1
}

key_file_of() {
  printf '%s/keel-dns-key-%s.conf\n' "$INCLUDE_DIR" "$(lower "$1")"
}

transfers() {
  local server=$1 zone=$2 keyfile=${3:-} out
  local args=(+time=3 +tries=1)
  if [ -n "$keyfile" ]; then
    args+=(-k "$keyfile")
  fi
  out=$(dig "${args[@]}" @"$server" "$zone" AXFR 2>&1) || return 1
  [ "$(grep -cE '^[^;].*[[:space:]]SOA[[:space:]]' <<<"$out")" -ge 2 ]
}

does_not_transfer() {
  ! transfers "$@"
}

answers_over_tcp() {
  dig +tcp +time=3 +tries=1 +norecurse @"$1" "$2" SOA 2>/dev/null | grep -q 'status:'
}

recursion_refused() {
  dig +time=3 +tries=1 +recurse @"$1" "recursion-$STAMP.example.net" A 2>&1 | grep -q 'status: REFUSED'
}

in_local_network() {
  ip -4 -o addr show | python3 -c '
import ipaddress, sys
other = ipaddress.ip_address(sys.argv[1])
for line in sys.stdin:
    words = line.split()
    if "inet" in words:
        network = ipaddress.ip_interface(words[words.index("inet") + 1]).network
        if other in network:
            sys.exit(0)
sys.exit(1)
' "$1"
}

add_hosts_line() {
  printf '%s %s %s\n' "$2" "$1" "$HOSTS_MARK" >>"$HOSTS"
  HOSTS_ADDED=yes
}

drop_hosts_line() {
  local kept
  kept=$(mktemp)
  grep -vF "$HOSTS_MARK" "$HOSTS" >"$kept" || true
  cat "$kept" >"$HOSTS"
  rm -f "$kept"
  HOSTS_ADDED=no
}

record() {
  local zone=$1 type=$2 name=$3 value=$4 priority=${5:-}
  local args=("zone=$zone" "type=\"$type\"" "name=\"$name\"" "value=\"$value\"")
  if [ -n "$priority" ]; then
    args+=("priority=$priority")
  fi
  call dns.record.create "${args[@]}" >/dev/null
}

user_active() {
  [ "$(call hosting.user.get "id=$1" 2>/dev/null | field data.state 2>/dev/null)" = active ]
}

site_active() {
  [ "$(call hosting.site.get "id=$1" 2>/dev/null | field data.state 2>/dev/null)" = active ]
}

issue_code() {
  need_keel
  role_is primary
  local account user site site_zone zone zone_id susp susp_zone susp_id code
  site_zone="svb$STAMP.test"
  zone="sva$STAMP.test"
  susp_zone="svs$STAMP.test"
  account=$(call keel.account.create kind=user | field data.id) || fail "keel ctl keel.account.create failed"
  remember account "$account"
  user=$(call hosting.user.create "name=sv$STAMP" "account=$account" | field data.id) || fail "keel ctl hosting.user.create failed"
  remember user "$user"
  check "the hosting user sv$STAMP turns active" eventually user_active "$user"
  site=$(call hosting.site.create "user=$user" "domain=\"$site_zone\"" dnsZone=true | field data.id) || fail "keel ctl hosting.site.create with a zone failed"
  remember site "$site"
  remember zone_b "$site_zone"
  check "the site $site_zone turns active" eventually site_active "$site"

  zone_id=$(call dns.zone.create "name=\"$zone\"" | field data.id) || fail "keel ctl dns.zone.create of $zone failed"
  remember zone_a "$zone"
  remember zone_a_id "$zone_id"
  check "dns.record.create adds an A record" record "$zone_id" A @ 192.0.2.10
  check "dns.record.create adds an AAAA record" record "$zone_id" AAAA @ 2001:db8::10
  check "dns.record.create adds an MX record" record "$zone_id" MX @ "mail.$zone" 10
  check "dns.record.create adds a TXT record of ${#DKIM} characters, longer than one character string" record "$zone_id" TXT dkim._domainkey "$DKIM"

  susp=$(call keel.account.create kind=user | field data.id) || fail "keel ctl keel.account.create failed"
  remember account_s "$susp"
  susp_id=$(call dns.zone.create "name=\"$susp_zone\"" "account=$susp" | field data.id) || fail "keel ctl dns.zone.create of $susp_zone failed"
  remember zone_s "$susp_zone"
  remember zone_s_id "$susp_id"

  local each
  for each in "$zone" "$site_zone" "$susp_zone"; do
    check "the zone $each turns active" eventually zone_active "$each"
    check "named answers $each authoritatively" eventually authoritative "$each"
  done
  code=$(call dns.secondary.pair_code | field data.code) || fail "keel ctl dns.secondary.pair_code failed"
  check "the pair code reads PAIR-XXXX-XXXX" grep -qE '^PAIR-[0-9A-Z]{4}-[0-9A-Z]{4}$' <<<"$code"
  finish "on the secondary run: hack/secondary-vm.sh pair $(recall url) $code"
}

own_instance() {
  curl -sf --cacert "$CERT" "https://$(listen_of)/api/v1/instance" | field instanceId
}

pair() {
  local url=${1:-} code=${2:-}
  [ -n "$url" ] && [ -n "$code" ] || { usage >&2; fail "the primary's url and the pair code are required"; }
  need_keel
  role_is secondary
  local linked
  linked=$(call peer.create "url=\"$url\"" "code=\"$code\"") || fail "keel ctl peer.create did not pair with $url"
  check "the link to the primary is active and offers dns" json_holds "$linked" 'doc["data"]["status"] == "active" and "dns" in doc["data"]["products"]'
  remember link "$(field data.id <<<"$linked")"
  remember primary_url "$url"
  finish "on the primary run: hack/secondary-vm.sh secondary $(recall address) $(own_instance)"
}

resolution_proof() {
  local link=$1 nameserver=$2 address=$3 created id
  if [ ! -w "$HOSTS" ]; then
    say "skipped: $HOSTS is not writable, so the name $nameserver cannot be made to resolve for the call"
    return 0
  fi
  add_hosts_line "$nameserver" "$address"
  created=$(call dns.secondary.create "peer=$link" "nameserver=\"$nameserver\"" 'addresses=[]') || {
    drop_hosts_line
    return 1
  }
  drop_hosts_line
  json_holds "$created" "doc['data']['addresses'] == ['$address']" || return 1
  id=$(field data.id <<<"$created")
  called dns.secondary.delete "ids=[\"$id\"]" || return 1
  eventually secondary_gone "$id"
}

secondary_gone() {
  ! exists dns.secondary.get "$1"
}

secondary_active() {
  [ "$(row dns.secondary.list "" id "$1" state 2>/dev/null)" = active ]
}

secondary() {
  local address=${1:-} instance=${2:-}
  [ -n "$address" ] && [ -n "$instance" ] || { usage >&2; fail "the secondary's address and instance are required"; }
  need_keel
  role_is primary
  local link nameserver created server zones zone serial serials keyfile
  link=$(row peer.list "" instanceId "$instance" id) || fail "no link of the instance $instance; pair the secondary first"
  check "the link of the secondary is active" test "$(row peer.list "" instanceId "$instance" status)" = active
  remember link "$link"
  nameserver="ns2-$STAMP.keel-vm.test"
  remember nameserver "$nameserver"
  check "dns.secondary.create with no addresses takes the address $nameserver resolves to" resolution_proof "$link" "$nameserver" "$address"
  zones=("$(recall zone_a)" "$(recall zone_b)" "$(recall zone_s)")
  for zone in "${zones[@]}"; do
    check "the NS records of $zone no longer name the throwaway server" eventually lacks_ns "$zone" "$nameserver"
  done
  created=$(call dns.secondary.create "peer=$link" "nameserver=\"$nameserver\"" "addresses=[\"$address\"]") || fail "keel ctl dns.secondary.create failed"
  server=$(field data.id <<<"$created")
  remember server "$server"
  check "the server is active with the address $address" json_holds "$created" "doc['data']['state'] == 'active' and doc['data']['addresses'] == ['$address']"
  keyfile=$(key_file_of "$server")
  check "the key file of the server is written" eventually test -f "$keyfile"
  for zone in "${zones[@]}"; do
    check "the NS records of $zone name $nameserver" eventually has_ns "$zone" "$nameserver"
    check "the zone $zone is active" eventually zone_active "$zone"
  done
  serials=""
  for zone in "${zones[@]}"; do
    serial=$(stable_serial "$zone") || fail "the serial of $zone did not settle"
    serials="$serials $zone=$serial"
    check "a transfer of $zone with the key of the server is accepted" transfers 127.0.0.1 "$zone" "$keyfile"
  done
  remember zones "${zones[*]}"
  finish "on the secondary run: hack/secondary-vm.sh primary $nameserver$serials"
}

replica_state() {
  [ "$(row dns.replica.list "$1" name "$1" state 2>/dev/null)" = "$2" ]
}

replica_gone() {
  ! row dns.replica.list "$1" name "$1" id >/dev/null 2>&1
}

sync_primary() {
  call dns.primary.sync "id=$(recall primary_id)" >/dev/null
}

sync_until() {
  sync_primary && "$@"
}

problem_open() {
  [ "$(row notify.problem.list "" key "$1" open 2>/dev/null)" = True ]
}

txt_value_is() {
  local got want
  got=$(dig @127.0.0.1 "dkim._domainkey.$1" TXT +norecurse +short +time=2 +tries=1 | tr -d '" \n')
  want=$(tr -d ' ' <<<"$DKIM")
  [ "$got" = "$want" ]
}

txt_has_several_strings() {
  [ "$(dig @127.0.0.1 "dkim._domainkey.$1" TXT +norecurse +short +time=2 +tries=1 | grep -o '" "' | wc -l)" -ge 1 ]
}

answer_is() {
  [ "$(dig @127.0.0.1 "$1" "$2" +norecurse +short +time=2 +tries=1 | head -n 1)" = "$3" ]
}

primary_server() {
  local nameserver=${1:-}
  shift || true
  [ -n "$nameserver" ] && [ "$#" -eq 3 ] || { usage >&2; fail "the name server and three zone=serial pairs are required"; }
  need_keel
  role_is secondary
  local link created id pair zone serial zones=() serials=()
  check "no problem dns.primary.failed is open before the primary is added" test "$(row notify.problem.list "" key dns.primary.failed open 2>/dev/null || echo none)" != True
  link=$(recall link)
  for pair in "$@"; do
    zone=${pair%%=*}
    serial=${pair#*=}
    [[ $zone =~ ^[a-z0-9.-]+$ && $serial =~ ^[0-9]+$ ]] || fail "$pair is not <zone>=<serial>"
    zones+=("$zone")
    serials+=("$serial")
  done
  created=$(call dns.primary.create "peer=$link") || fail "keel ctl dns.primary.create failed"
  id=$(field data.id <<<"$created")
  remember primary_id "$id"
  remember nameserver "$nameserver"
  remember zones "${zones[*]}"
  check "the primary is linked and its transfer address is the one of its link" json_holds "$created" "doc['data']['peer'] == '$link' and len(doc['data']['addresses']) >= 1"
  called dns.primary.sync "id=$id" || fail "keel ctl dns.primary.sync failed"
  local at=0
  for zone in "${zones[@]}"; do
    check "the replica of $zone turns active" eventually_every 2 sync_until replica_state "$zone" active
    check "named answers $zone authoritatively" eventually authoritative "$zone"
    check "named serves $zone with the serial ${serials[$at]} of the primary" eventually serial_is "$zone" "${serials[$at]}"
    check "the NS records of $zone name $nameserver" has_ns "$zone" "$nameserver"
    at=$((at + 1))
  done
  local first=${zones[0]}
  check "$first answers its A record" answer_is "$first" A 192.0.2.10
  check "$first answers its AAAA record" answer_is "$first" AAAA 2001:db8::10
  check "$first answers its MX record" answer_is "$first" MX "10 mail.$first."
  check "$first answers the TXT record of ${#DKIM} characters whole" txt_value_is "$first"
  check "the TXT record comes in more than one character string" txt_has_several_strings "$first"
  remember zone_a "${zones[0]}"
  remember zone_b "${zones[1]}"
  remember zone_s "${zones[2]}"
  finish "the secondary serves the zones of the primary; on the primary run: hack/secondary-vm.sh change"
}

change_zone() {
  need_keel
  role_is primary
  local zone id n before after at
  zone=$(recall zone_a)
  id=$(recall zone_a_id)
  n=$(($(recall_or changes 0) + 1))
  remember changes "$n"
  before=$(serial_of "$zone")
  check "dns.record.create adds changed$n.$zone" record "$id" A "changed$n" "192.0.2.$((100 + n))"
  at=$EPOCHREALTIME
  check "named serves a new serial of $zone" eventually serial_changed "$zone" "$before"
  after=$(stable_serial "$zone") || fail "the serial of $zone did not settle"
  finish "on the secondary run within 10 seconds: hack/secondary-vm.sh changed $zone $after $at"
}

since() {
  awk -v a="$1" -v b="$EPOCHREALTIME" 'BEGIN { printf "%.1f", b - a }'
}

over_ten() {
  awk -v e="$1" 'BEGIN { exit !(e > 10) }'
}

changed() {
  local zone=${1:-} serial=${2:-} epoch=${3:-}
  [ -n "$zone" ] && [ -n "$serial" ] && [ -n "$epoch" ] || { usage >&2; fail "the zone, the serial and the epoch that change printed are required"; }
  need_keel
  role_is secondary
  local waited=no elapsed
  while ! serial_is "$zone" "$serial"; do
    waited=yes
    if over_ten "$(since "$epoch")"; then
      break
    fi
    sleep 0.2
  done
  elapsed=$(since "$epoch")
  if ! serial_is "$zone" "$serial"; then
    say "FAILED: the secondary serves $(serial_of "$zone") of $zone $elapsed seconds after the change on the primary, not $serial"
    failures=$((failures + 1))
  elif over_ten "$elapsed"; then
    say "FAILED: the serial $serial of $zone is served, but $elapsed seconds after the change on the primary is more than 10 or the clocks of the two machines disagree"
    failures=$((failures + 1))
  elif [ "$waited" = yes ]; then
    say "ok: the serial $serial of $zone arrived $elapsed seconds after the change on the primary"
  else
    say "ok: the serial $serial of $zone was already served $elapsed seconds after the change on the primary"
  fi
  finish "the signed NOTIFY of the primary moved the zone"
}

refused() {
  local other=${1:-}
  [ -n "$other" ] || { usage >&2; fail "the address of the other machine is required"; }
  need_keel
  local zone
  for zone in $(recall zones); do
    check "a transfer of $zone from 127.0.0.1 without the key is refused" does_not_transfer 127.0.0.1 "$zone"
  done
  check "named of $other answers over TCP" answers_over_tcp "$other" "$(recall zone_a)"
  for zone in $(recall zones); do
    check "a transfer of $zone from $other without the key is refused" does_not_transfer "$other" "$zone"
  done
  if in_local_network "$other"; then
    say "skipped: $other lies in a network of this machine, which named admits to recursion; try it from a machine outside"
  else
    check "a recursive query to $other is refused" recursion_refused "$other"
  fi
  finish "no transfer without the key and no recursion for a stranger"
}

conflict() {
  local given=${1:-}
  need_keel
  local zone id primary_serial
  if [ "$(recall role)" = secondary ]; then
    zone="svc$STAMP.test"
    id=$(call dns.zone.create "name=\"$zone\"" | field data.id) || fail "keel ctl dns.zone.create of $zone failed"
    remember conflict_zone "$zone"
    remember conflict_id "$id"
    check "dns.record.create adds only-local.$zone, which the primary does not hold" record "$id" A only-local 192.0.2.99
    check "the local zone $zone turns active" eventually zone_active "$zone"
    check "named answers $zone authoritatively" eventually authoritative "$zone"
    finish "on the primary run: hack/secondary-vm.sh conflict $zone"
  else
    [ -n "$given" ] || { usage >&2; fail "the zone the secondary holds is required"; }
    id=$(call dns.zone.create "name=\"$given\"" | field data.id) || fail "keel ctl dns.zone.create of $given failed"
    remember conflict_zone "$given"
    remember conflict_id "$id"
    check "the zone $given turns active on the primary" eventually zone_active "$given"
    primary_serial=$(stable_serial "$given") || fail "the serial of $given did not settle"
    finish "on the secondary run: hack/secondary-vm.sh conflicted $given $primary_serial"
  fi
}

local_answers_alone() {
  answer_is "only-local.$1" A 192.0.2.99
}

conflicted() {
  local zone=${1:-} serial=${2:-}
  [ -n "$zone" ] && [ -n "$serial" ] || { usage >&2; fail "the zone and the serial are required"; }
  need_keel
  role_is secondary
  check "the replica of $zone is held while the local zone has the name" eventually_every 2 sync_until replica_state "$zone" held
  check "the local zone still answers authoritatively with its own record" local_answers_alone "$zone"
  check "the local zone is deleted" called dns.zone.delete "ids=[\"$(recall conflict_id)\"]"
  check "the local zone is gone" eventually zone_gone "$zone"
  check "the replica of $zone turns active" eventually_every 2 sync_until replica_state "$zone" active
  check "named serves $zone with the serial $serial of the primary" eventually serial_is "$zone" "$serial"
  check "the record only the local zone held is no longer answered" test -z "$(dig @127.0.0.1 "only-local.$zone" A +norecurse +short +time=2 +tries=1)"
  forget conflict_zone
  forget conflict_id
  finish "the primary's zone took the name once the local zone was gone"
}

suspend() {
  need_keel
  role_is primary
  local account zone
  account=$(recall account_s)
  zone=$(recall zone_s)
  check "keel.account.suspend suspends the account of $zone" called keel.account.suspend "id=$account"
  remember suspended yes
  check "named of the primary stops serving $zone" eventually not_authoritative "$zone"
  finish "on the secondary run: hack/secondary-vm.sh suspended $zone"
}

suspended() {
  local zone=${1:-}
  [ -n "$zone" ] || { usage >&2; fail "the zone is required"; }
  need_keel
  role_is secondary
  check "the replica of $zone is removed by the next sync" eventually_every 2 sync_until replica_gone "$zone"
  check "named no longer answers $zone authoritatively" eventually not_authoritative "$zone"
  local other
  for other in $(recall zones); do
    [ "$other" = "$zone" ] || check "named still answers $other authoritatively" authoritative "$other"
  done
  finish "on the primary run: hack/secondary-vm.sh resume"
}

resume() {
  need_keel
  role_is primary
  local account zone serial
  account=$(recall account_s)
  zone=$(recall zone_s)
  check "keel.account.resume resumes the account of $zone" called keel.account.resume "id=$account"
  forget suspended
  check "the zone $zone turns active again" eventually zone_active "$zone"
  check "named answers $zone authoritatively again" eventually authoritative "$zone"
  serial=$(stable_serial "$zone") || fail "the serial of $zone did not settle"
  finish "on the secondary run: hack/secondary-vm.sh resumed $zone $serial"
}

resumed() {
  local zone=${1:-} serial=${2:-}
  [ -n "$zone" ] && [ -n "$serial" ] || { usage >&2; fail "the zone and the serial are required"; }
  need_keel
  role_is secondary
  check "the replica of $zone turns active again" eventually_every 2 sync_until replica_state "$zone" active
  check "named answers $zone authoritatively again" eventually authoritative "$zone"
  check "named serves $zone with the serial $serial of the primary" eventually serial_is "$zone" "$serial"
  finish "the replica came back with the account"
}

primary_file() {
  printf '%s/keel-dns-primary-%s.conf\n' "$INCLUDE_DIR" "$(lower "$(recall primary_id)")"
}

watch_loop() {
  local file=$1 zone
  shift
  echo $$ >"$file.pid"
  while :; do
    for zone in "$@"; do
      if authoritative "$zone"; then
        echo ok >>"$file"
      else
        echo "miss $zone" >>"$file"
      fi
    done
    sleep 0.2
  done
}

watch_start() {
  need_keel
  role_is secondary
  [ ! -e "$WATCH.pid" ] || fail "a watch is already running; run rotated to stop it"
  local before zones self
  before=$(sha256sum "$(primary_file)" | cut -d' ' -f1)
  remember rotate_before "$before"
  read -r -a zones <<<"$(recall zones)"
  self=$(realpath -- "$0")
  : >"$WATCH"
  setsid nohup "$self" watch-loop "$WATCH" "${zones[@]}" >/dev/null 2>&1 </dev/null &
  check "the loop of queries writes answers" eventually test -s "$WATCH"
  finish "on the primary run: hack/secondary-vm.sh rotate; then here: hack/secondary-vm.sh rotated"
}

keep_key() {
  install -m 0600 /dev/null "$KEYCOPY"
  cat "$(key_file_of "$(recall server)")" >"$KEYCOPY"
}

rotate_key() {
  need_keel
  role_is primary
  local server keyfile zone before
  server=$(recall server)
  keyfile=$(key_file_of "$server")
  zone=$(recall zone_a)
  before=$(sha256sum "$keyfile" | cut -d' ' -f1)
  keep_key
  check "a transfer of $zone with the current key is accepted" transfers 127.0.0.1 "$zone" "$KEYCOPY"
  check "keel ctl dns.secondary.rotate issues a new secret" called dns.secondary.rotate "id=$server"
  check "the key file holds the new secret" eventually key_changed "$keyfile" "$before"
  check "a transfer of $zone with the new key is accepted" eventually transfers 127.0.0.1 "$zone" "$keyfile"
  check "a transfer of $zone with the old key is refused" eventually does_not_transfer 127.0.0.1 "$zone" "$KEYCOPY"
  rm -f "$KEYCOPY"
  finish "on the secondary run: hack/secondary-vm.sh rotated"
}

key_changed() {
  [ "$(sha256sum "$1" | cut -d' ' -f1)" != "$2" ]
}

key_taken() {
  sync_primary || return 1
  key_changed "$(primary_file)" "$(recall rotate_before)"
}

rotated() {
  need_keel
  role_is secondary
  [ -e "$WATCH.pid" ] || fail "no watch is running; run watch before rotate"
  check "the new key of the primary reaches this machine" eventually_every 3 key_taken
  kill "$(cat "$WATCH.pid")" || say "  the loop of queries had already ended"
  sleep 1.5
  local total misses
  total=$(grep -c . "$WATCH" || true)
  misses=$(grep -c '^miss' "$WATCH" || true)
  say "  the loop asked $total times and missed $misses"
  check "the loop asked often enough to cover the rotation" test "$total" -ge 20
  check "not one authoritative answer was missed during the rotation" test "$misses" -eq 0
  if [ "$misses" -ne 0 ]; then
    grep '^miss' "$WATCH" | sort | uniq -c | sed 's/^/  /'
  fi
  rm -f "$WATCH" "$WATCH.pid"
  forget rotate_before
  finish "on the primary run: hack/secondary-vm.sh change, then on the secondary the command it prints, to prove a transfer under the new key"
}

delete_server() {
  need_keel
  role_is primary
  local server keyfile zone nameserver
  server=$(recall server)
  nameserver=$(recall nameserver)
  keyfile=$(key_file_of "$server")
  keep_key
  check "a transfer of $(recall zone_a) with the current key is accepted" transfers 127.0.0.1 "$(recall zone_a)" "$KEYCOPY"
  check "keel ctl dns.secondary.delete removes the server" called dns.secondary.delete "ids=[\"$server\"]"
  check "the server is gone" eventually secondary_gone "$server"
  for zone in $(recall zones); do
    check "a transfer of $zone with the old key is refused" eventually does_not_transfer 127.0.0.1 "$zone" "$KEYCOPY"
    check "the NS records of $zone no longer name $nameserver" eventually lacks_ns "$zone" "$nameserver"
  done
  check "the key file of the server is removed" eventually test ! -e "$keyfile"
  rm -f "$KEYCOPY"
  forget server
  finish "on the secondary run: hack/secondary-vm.sh deleted"
}

primary_file_gone() {
  [ ! -e "$1" ] && ! grep -qF "$(basename "$1")" "$INDEX"
}

deleted() {
  need_keel
  role_is secondary
  local id file zone
  id=$(recall primary_id)
  file=$(primary_file)
  as_keel ctl dns.primary.sync "id=$id" --out json || say "  dns.primary.sync answered with the failure above, as it should"
  check "the problem dns.primary.failed is raised" eventually_every 2 problem_open dns.primary.failed
  for zone in $(recall zones); do
    check "named still answers $zone authoritatively" authoritative "$zone"
    check "the replica of $zone is still listed" test "$(row dns.replica.list "$zone" name "$zone" state)" = active
  done
  check "keel ctl dns.primary.delete removes the primary with its replicas" called dns.primary.delete "ids=[\"$id\"]"
  for zone in $(recall zones); do
    check "the replica of $zone is gone" eventually replica_gone "$zone"
    check "named no longer answers $zone authoritatively" eventually not_authoritative "$zone"
  done
  check "the file of the primary and its include in the index are gone" eventually primary_file_gone "$file"
  check "named-checkconf -z accepts what is left" named-checkconf -z
  forget primary_id
  finish "the revocation is proven end to end; run cleanup on each machine"
}

delete_if_there() {
  local what=$1 function=$2 id=$3 get=$4
  if exists "$get" "$id"; then
    check "$what is deleted" called "$function" "ids=[\"$id\"]"
  else
    say "left alone: $what is already gone"
  fi
}

delete_link() {
  local link
  link=$(recall_or link "")
  [ -n "$link" ] || return 0
  if exists peer.get "$link"; then
    check "keel ctl peer.delete deletes the link $link" called peer.delete "id=$link"
  else
    say "left alone: the link $link is already gone"
  fi
}

delete_account() {
  local account
  account=$(recall_or "$1" "")
  [ -n "$account" ] || return 0
  if exists keel.account.get "$account"; then
    check "keel ctl keel.account.delete queues the deletion of the account $account with what it holds" called keel.account.delete "id=$account"
  else
    say "left alone: the account $account is already gone"
  fi
}

cleanup() {
  need_keel
  local role id
  role=$(recall_or role none)
  [ "$role" != none ] || fail "$STATE holds no role; nothing was created here"
  if [ -e "$WATCH.pid" ]; then
    kill "$(cat "$WATCH.pid")" || say "  the loop of queries had already ended"
    rm -f "$WATCH" "$WATCH.pid"
  fi
  if [ "$role" = primary ]; then
    id=$(recall_or server "")
    if [ -n "$id" ]; then
      delete_if_there "the secondary server $id" dns.secondary.delete "$id" dns.secondary.get
    fi
    if [ "$(recall_or suspended no)" = yes ]; then
      check "keel.account.resume resumes the suspended account" called keel.account.resume "id=$(recall account_s)"
    fi
    id=$(recall_or zone_a_id "")
    if [ -n "$id" ]; then
      delete_if_there "the zone $(recall_or zone_a "")" dns.zone.delete "$id" dns.zone.get
    fi
    id=$(recall_or conflict_id "")
    if [ -n "$id" ]; then
      delete_if_there "the zone $(recall_or conflict_zone "")" dns.zone.delete "$id" dns.zone.get
    fi
    delete_account account
    delete_account account_s
    delete_link
  else
    id=$(recall_or primary_id "")
    if [ -n "$id" ]; then
      delete_if_there "the primary $id with its replicas" dns.primary.delete "$id" dns.primary.get
    fi
    id=$(recall_or conflict_id "")
    if [ -n "$id" ]; then
      delete_if_there "the local zone $(recall_or conflict_zone "")" dns.zone.delete "$id" dns.zone.get
    fi
    delete_link
  fi
  drop_hosts_line
  rm -f "$KEYCOPY" "$STATE"
  finish "what this script created on this machine is deleted; keel, bind and the trust anchors stay"
}

case "${1:-}" in
  install) shift; install_keel "$@" ;;
  trust) shift; trust "$@" ;;
  code) issue_code ;;
  pair) shift; pair "$@" ;;
  secondary) shift; secondary "$@" ;;
  primary) shift; primary_server "$@" ;;
  change) change_zone ;;
  changed) shift; changed "$@" ;;
  refused) shift; refused "$@" ;;
  conflict) shift; conflict "$@" ;;
  conflicted) shift; conflicted "$@" ;;
  suspend) suspend ;;
  suspended) shift; suspended "$@" ;;
  resume) resume ;;
  resumed) shift; resumed "$@" ;;
  watch) watch_start ;;
  rotate) rotate_key ;;
  rotated) rotated ;;
  delete) delete_server ;;
  deleted) deleted ;;
  cleanup) cleanup ;;
  watch-loop) shift; watch_loop "$@" ;;
  -h | --help) usage ;;
  *) usage >&2; exit 2 ;;
esac
