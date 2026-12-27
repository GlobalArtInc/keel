#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
owns C13

BR=br-stand
GW=10.88.0.1
MIP=10.88.0.2
PROBE_URL=https://$MIRROR/v2/
OUTIF=$(ip route show default | awk '{print $5; exit}')

cleanup() {
  iptables -t nat -D POSTROUTING -s 10.88.0.0/24 -o "$OUTIF" -j MASQUERADE 2>/dev/null || true
  iptables -D FORWARD -i "$BR" -o "$OUTIF" -j ACCEPT 2>/dev/null || true
  iptables -D FORWARD -i "$OUTIF" -o "$BR" -m state --state RELATED,ESTABLISHED -j ACCEPT 2>/dev/null || true
  ip netns del machine >/dev/null 2>&1 || true
  ip link del "$BR" >/dev/null 2>&1 || true
  podman rm -f stand_net >/dev/null 2>&1 || true
}
trap cleanup EXIT
require ip iptables

ip link add "$BR" type bridge
ip addr add "$GW/24" dev "$BR"
ip link set "$BR" up
ip netns add machine
ip link add veth-m type veth peer name veth-mb
ip link set veth-mb master "$BR"
ip link set veth-mb up
ip link set veth-m netns machine
ip -n machine link set lo up
ip -n machine addr add "$MIP/24" dev veth-m
ip -n machine link set veth-m up
ip -n machine route add default via "$GW"
sysctl -wq net.ipv4.ip_forward=1
iptables -t nat -A POSTROUTING -s 10.88.0.0/24 -o "$OUTIF" -j MASQUERADE
iptables -A FORWARD -i "$BR" -o "$OUTIF" -j ACCEPT
iptables -A FORWARD -i "$OUTIF" -o "$BR" -m state --state RELATED,ESTABLISHED -j ACCEPT

egress() { ip netns exec machine curl -sS -o /dev/null -m 8 -w '%{http_code}' "$PROBE_URL" 2>>"$STAND_LOG" || echo fail; }

before=$(egress)
note C13 "the machine reaches out before Docker" "machine egress to the mirror returned '$before' (FORWARD policy $(iptables -S FORWARD | head -n1))"

run_fact bash engines/install-docker-deb.sh
after_install=$(egress)
note C13 "the machine reaches out after Docker is installed" "egress '$after_install'; FORWARD policy now $(iptables -S FORWARD | head -n1)"

systemctl restart docker
sleep 3
after_restart=$(egress)
note C13 "the machine reaches out after Docker restarts" "egress '$after_restart'; FORWARD policy $(iptables -S FORWARD | head -n1)"

if pull "$IMG_ALPINE" podman; then
  pod=$(podman run --rm "$IMG_ALPINE" sh -c "wget -qO- -T 8 $PROBE_URL >/dev/null 2>&1 && echo ok || echo fail" 2>>"$STAND_LOG" || echo fail)
  note C13 "a Podman container reaches out while Docker is present" "podman container egress '$pod'"
else
  note C13 "a Podman container could not be tested" "the base image was not pulled"
fi

note C13 "a KeelVM machine is replaced by a network namespace here" \
  "nesting a second VM exceeds this stand; the three facts above stand in for the machine's connectivity"
