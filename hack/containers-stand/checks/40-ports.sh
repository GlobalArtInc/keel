#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env
owns C6

HOST_IP=10.77.0.1
NB_IP=10.77.0.2
OTHER_IP=10.77.0.3
LOOP_PORT=18080
SITE_PORT=18081
ruleset=$(mktemp)

cleanup() {
  nft delete table inet keel_stand_count >/dev/null 2>&1 || true
  nft delete table inet keel_containers >/dev/null 2>&1 || true
  "$CLI" rm -f stand_lo stand_site >/dev/null 2>&1 || true
  ip netns del nb >/dev/null 2>&1 || true
  ip link del veth-h >/dev/null 2>&1 || true
  rm -f "$ruleset"
}
trap cleanup EXIT
require nft ip
pull_or_bail "$IMG_NGINX" C6

ip link add veth-h type veth peer name veth-n
ip netns add nb
ip link set veth-n netns nb
ip addr add "$HOST_IP/24" dev veth-h
ip addr add "$OTHER_IP/24" dev veth-h
ip link set veth-h up
ip -n nb addr add "$NB_IP/24" dev veth-n
ip -n nb link set veth-n up
ip -n nb route add 127.0.0.0/8 via "$HOST_IP" dev veth-n
sysctl -wq net.ipv4.conf.all.rp_filter=0
sysctl -wq net.ipv4.conf.veth-h.rp_filter=0
ip netns exec nb sysctl -wq net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.veth-n.rp_filter=0 \
  net.ipv4.conf.all.route_localnet=1 net.ipv4.conf.veth-n.route_localnet=1

reach_nb() { ip netns exec nb curl -s -o /dev/null -m 4 -w '%{http_code}' "$1" 2>>"$STAND_LOG" || true; }
reach_srv() { curl -s -o /dev/null -m 4 -w '%{http_code}' "$1" 2>>"$STAND_LOG" || true; }
fate_of() {
  local code=0
  curl -s -o /dev/null -m 4 "$1" 2>>"$STAND_LOG" || code=$?
  printf '%s' "$code"
}

run_fact "$CLI" run -d --name stand_lo -p "127.0.0.1:$LOOP_PORT:80" "$IMG_NGINX"
run_fact "$CLI" run -d --name stand_site -p "$HOST_IP:$SITE_PORT:80" "$IMG_NGINX"
sleep 2

nft -f - <<EOF
table inet keel_stand_count {
	counter stand_hits { }
	chain prerouting {
		type filter hook prerouting priority -320; policy accept;
		iifname "veth-h" ip daddr 127.0.0.1 tcp dport $LOOP_PORT counter name stand_hits
	}
}
EOF
lo_pre=$(reach_nb "http://127.0.0.1:$LOOP_PORT/")
lo_packets=$(nft list counter inet keel_stand_count stand_hits 2>>"$STAND_LOG" | awk '$1 == "packets" { print $2 }')
lo_packets=${lo_packets:-unknown}
nft delete table inet keel_stand_count
site_pre=$(reach_nb "http://$HOST_IP:$SITE_PORT/")
log "before rules: loopback=$lo_pre packets=$lo_packets site=$site_pre"

cat >"$ruleset" <<EOF
table inet keel_containers {
	set panel {
		type ipv4_addr
		elements = { $OTHER_IP }
	}
	chain prerouting {
		type filter hook prerouting priority -310; policy accept;
		iif "lo" accept
		ip daddr 127.0.0.0/8 drop
		ip daddr $HOST_IP tcp dport $SITE_PORT ip saddr != @panel drop
	}
}
EOF
run_fact nft -f "$ruleset"
verdict C6 "the keel_containers ruleset loads with nft" \
  "nft accepted the table at priority -310" "nft rejected the ruleset; see log" \
  nft list table inet keel_containers

lo_post=$(reach_nb "http://127.0.0.1:$LOOP_PORT/")
if [ "$ENGINE" = docker-deb ]; then
  if [ "$lo_pre" = 200 ]; then
    verdict C6 "the rule closes a 127.0.0.1 port to a neighbour" \
      "before=200 with $lo_packets packets seen on veth-h, after='$lo_post'" \
      "the neighbour still reached it (after=$lo_post)" \
      test "$lo_post" != 200
  else
    dnat=$(iptables -t nat -S DOCKER 2>&1 | tr '\n' ';' || true)
    not_proven C6 "the rule closes a 127.0.0.1 port to a neighbour" \
      "the control got '$lo_pre' before the rule; $lo_packets packets for 127.0.0.1:$LOOP_PORT arrived on veth-h; nat DOCKER: $dnat"
  fi
else
  note C6 "loopback port before/after the rule on $ENGINE" \
    "neighbour got before='$lo_pre' after='$lo_post'; $lo_packets packets for 127.0.0.1:$LOOP_PORT arrived on veth-h before the rule"
fi

site_post=$(reach_nb "http://$HOST_IP:$SITE_PORT/")
if [ "$site_pre" = 200 ]; then
  verdict C6 "a port on the private site address is closed to a non-panel neighbour" \
    "before=200, after='$site_post'" "the neighbour still reached the site port (after=$site_post)" \
    test "$site_post" != 200
else
  not_proven C6 "the site-address rule closes a neighbour" \
    "the control did not reach the site port before the rule (got '$site_pre')"
fi

srv_pre=$(reach_srv "http://$HOST_IP:$SITE_PORT/")
nft add chain inet keel_containers output "{ type filter hook output priority -310; policy accept; }"
nft add rule inet keel_containers output ip daddr "$HOST_IP" tcp dport "$SITE_PORT" ip saddr != @panel drop
srv_post=$(reach_srv "http://$HOST_IP:$SITE_PORT/")
log "server to site: before output chain=$srv_pre after=$srv_post"
if [ "$srv_pre" = 200 ]; then
  verdict C6 "the output chain closes the site port for the server itself" \
    "before the output chain=200, after='$srv_post'" "the server still reached the site port (after=$srv_post)" \
    test "$srv_post" != 200
else
  not_proven C6 "the output chain closes the server" \
    "the server did not reach the site port before the output chain (got '$srv_pre')"
fi

lo_running=$(fate_of "http://127.0.0.1:$LOOP_PORT/")
nft add rule inet keel_containers output ip daddr 127.0.0.1 tcp dport "{ $LOOP_PORT }" \
  tcp flags "& (fin | syn | rst | ack) == syn" reject with tcp reset
lo_refused=$(fate_of "http://127.0.0.1:$LOOP_PORT/")
if [ "$lo_running" = 0 ]; then
  verdict C6 "the output chain refuses a 127.0.0.1 port before the engine redirects it" \
    "a new connection to a running container is refused (curl 0 before, $lo_refused after)" \
    "the engine is reached before the rule (curl $lo_refused)" test "$lo_refused" = 7
else
  not_proven C6 "the output chain refuses a 127.0.0.1 port" \
    "the server did not reach the port before the rule (curl $lo_running)"
fi

nft add element inet keel_containers panel "{ $NB_IP }"
site_panel=$(reach_nb "http://$HOST_IP:$SITE_PORT/")
verdict C6 "the same port opens once the neighbour is a panel address" \
  "HTTP $site_panel after adding $NB_IP to the panel set" \
  "the port stayed closed to the panel address (HTTP $site_panel)" \
  test "$site_panel" = 200

nft delete table inet keel_containers
srv_reopen=$(reach_srv "http://$HOST_IP:$SITE_PORT/")
if [ "$srv_pre" = 200 ]; then
  verdict C6 "deleting the keel table reopens the site port" \
    "the server got '$srv_reopen' once the table is gone (200 before, closed with it)" \
    "the port did not reopen after the table was deleted (got '$srv_reopen')" \
    test "$srv_reopen" = 200
else
  not_proven C6 "deleting the keel table reopens the site port" \
    "the server could not reach the site port even before the rules (got '$srv_pre')"
fi
note C6 "the rules do not survive a flush on their own" \
  "docs/design/15-containers.md keeps keel-containers.service to restore the rules within 30s; this stand deletes only its own table"
