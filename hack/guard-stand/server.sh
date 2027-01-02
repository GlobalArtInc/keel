#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: server.sh <step> [argument...]

Runs as root inside the throwaway Debian 13 machine that carries keel. bin/ beside it
holds the keel binary, built with demo, cluster, containers and guard, and the deploy directory
of the release; run.sh puts them there and names the step.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac

# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
GUARD=/var/lib/keel-guard
MIRROR=${STAND_MIRROR:-mirror.gcr.io/library}
ADMIN=stand
ACCOUNT=00000000000000000000000000

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json); }
answers() { ctl keel.product.list | jq -e 'has("data")' >/dev/null; }

prepare() {
  apt-get update -q
  apt-get install -y -q --no-install-recommends jq curl ca-certificates python3 tmux openssl iputils-ping tcpdump
}

install_keel() {
  bash bin/deploy/install.sh --product demo --binary "$PWD/bin/keel" --listen '[::]:1500' --yes
  eventually 60 answers
}

account() {
  ctl keel.principal.create "login=$ADMIN" level=admin "account=$ACCOUNT" >/dev/null
  ctl auth.token.create --as "$ADMIN" name=stand | jq -er .data.token
}

task_is_over() {
  case $(ctl task.get "id=$1" | jq -r .data.state) in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
guard_is_on() {
  ctl keel.product.list | jq -e '.data.data[] | select(.id == "guard") | .state == "enabled"' >/dev/null
}
enable_guard() {
  local answer task
  answer=$(ctl keel.product.enable id=guard)
  printf '%s\n' "$answer"
  task=$(jq -er .data.task.id <<<"$answer")
  eventually 600 task_is_over "$task"
  ctl task.get "id=$task"
  [ "$(ctl task.get "id=$task" | jq -r .data.state)" = "done" ] && eventually 180 guard_is_on
}

listeners() {
  cat >/etc/systemd/system/stand-listen.service <<EOF
[Unit]
Description=ports of the firewall stand

[Service]
ExecStart=/usr/bin/python3 $PWD/net.py listen 8101,8102,8103 8104,8105
Restart=always
RestartSec=1

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable --now stand-listen.service
}

web_proxy() {
  apt-get install -y -q --no-install-recommends nginx
  openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=panel.example \
    -keyout /etc/nginx/stand.key -out /etc/nginx/stand.crt 2>/dev/null
  rm -f /etc/nginx/sites-enabled/default
  cat >/etc/nginx/conf.d/stand.conf <<'EOF'
server {
    listen 8443 ssl;
    listen [::]:8443 ssl;
    http2 on;
    ssl_certificate /etc/nginx/stand.crt;
    ssl_certificate_key /etc/nginx/stand.key;
    location / {
        proxy_pass https://127.0.0.1:1500;
        proxy_ssl_verify off;
        proxy_http_version 1.1;
        proxy_set_header Host $host:$server_port;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    }
}
EOF
  nginx -t
  systemctl restart nginx
}

name_and_mail() {
  debconf-set-selections <<'EOF'
postfix postfix/mailname string panel.example
postfix postfix/main_mailer_type select Internet Site
EOF
  apt-get install -y -q --no-install-recommends bind9 postfix vsftpd
  systemctl restart postfix named
}

file_server() {
  useradd --create-home --shell /bin/bash ftpstand
  printf 'ftpstand:%s\n' "$1" | chpasswd
  printf 'write_enable=YES\n' >>/etc/vsftpd.conf
  systemctl restart vsftpd
}

engine() {
  local image
  "$KEEL" containers setup --shared-ids=accept
  for image in alpine:3.20 nginx:1.27-alpine; do
    eventually 120 podman pull "$MIRROR/$image"
  done
  podman run -d --name early -p 8201:80 "$MIRROR/nginx:1.27-alpine"
}

engine_table() { nft -s list table inet keel_containers || echo absent; }

container_network() {
  podman run -d --name late -p 8202:80 "$MIRROR/nginx:1.27-alpine" || return 1
  podman network create second || return 1
  podman run -d --name back --network second "$MIRROR/nginx:1.27-alpine" || return 1
}
resolves() { podman run --rm --network second "$MIRROR/alpine:3.20" wget -qO- -T 5 http://back/; }
reaches_server() {
  local gateway said
  gateway=$(podman network inspect second | jq -er '.[0].subnets[0].gateway') || return 1
  said=$(podman run --rm --network second "$MIRROR/alpine:3.20" nc -w 3 "$gateway" 8103 </dev/null)
  [ "$said" = answers ]
}

other_port() {
  printf 'Port 22\nPort 2200\n' >/etc/ssh/sshd_config.d/stand.conf
  systemctl restart ssh
}
own_port() {
  rm -f /etc/ssh/sshd_config.d/stand.conf
  systemctl restart ssh
}

ufw_on() {
  apt-get install -y -q --no-install-recommends ufw
  ufw allow 22/tcp
  ufw --force enable
}
ufw_off() {
  ufw --force disable
  apt-get purge -y -q ufw
}
firewalld_on() {
  apt-get install -y -q --no-install-recommends firewalld
  systemctl enable --now firewalld
}
firewalld_off() {
  systemctl disable --now firewalld
  apt-get purge -y -q firewalld
}
chain_on() {
  nft add table inet stand_other
  nft add chain inet stand_other input '{ type filter hook input priority 0; }'
  nft add rule inet stand_other input tcp dport 9999 drop
}
chain_off() { nft delete table inet stand_other; }

turn_on_beside() {
  local rows ports
  rows=$(ctl guard.port.list --as "$ADMIN" page=1 pageSize=500) || { printf '%s\n' "$rows"; return 1; }
  ports=$(jq -c '[.data.data[] | select(.isOffered) | {id, openTo: "everyone"}]' <<<"$rows")
  ctl guard.firewall.on --as "$ADMIN" "ports=$ports" 2>&1 || true
}
refused_beside() {
  local answer
  answer=$(turn_on_beside)
  printf '%s\n' "$answer"
  jq -e --arg name "$1" \
    '.ok == false and .error.key == "guard.refused.conflict" and (.error.params.names | contains($name))' \
    <<<"$answer" && has_no_table
}

has_no_table() {
  local tables
  tables=$(nft list tables) || return 1
  ! grep -qx 'table inet keel_guard' <<<"$tables"
}
unit_is_enabled() { [ "$(systemctl is-enabled keel-guard.service)" = enabled ]; }

open_again() {
  local rows revision answer
  rows=$(ctl guard.port.list --as "$ADMIN" page=1 pageSize=500) || return 1
  revision=$(jq -er --arg id "$1" '.data.data[] | select(.id == $id) | .revision' <<<"$rows") || return 1
  answer=$(ctl guard.port.edit --as "$ADMIN" "id=$1" "revision=$revision" openTo=everyone)
  printf '%s\n' "$answer"
  jq -e '.ok and .data.state == "applied"' <<<"$answer"
}

says_off() {
  local said
  said=$("$@") || return 1
  printf '%s\n' "$said"
  [ "$(head -n 1 <<<"$said")" = "the firewall is off: every port this server listens on is open" ]
}
says_on() { grep -qx 'the firewall is on' <<<"$(keel guard status)"; }

stop_keel() {
  systemctl stop keel.service
  systemctl kill --signal=KILL keel-privileged.service
  systemctl stop keel-privileged.service
  ! systemctl is-active --quiet keel.service && ! systemctl is-active --quiet keel-privileged.service \
    && ! pgrep -f 'bin/current privileged'
}
start_keel() {
  systemctl restart postgresql.service
  systemctl restart keel-privileged.service keel.service
  eventually 120 answers
}

free_bytes() { echo $(($(stat -f -c '%f' /) * $(stat -f -c '%S' /))); }
fill_disk() {
  local size part=0
  size=$(free_bytes)
  while [ "$size" -gt 65536 ]; do
    if fallocate -l "$size" "/var/stand-fill.$part" 2>/dev/null; then
      part=$((part + 1))
      size=$(free_bytes)
    else
      rm -f "/var/stand-fill.$part"
      size=$((size / 2))
    fi
  done
  dd if=/dev/zero of=/var/stand-fill.rest bs=4k 2>/dev/null || true
  if dd if=/dev/zero of="$GUARD/stand-probe" bs=4k count=1 conv=fsync 2>/dev/null; then
    echo "the disk still takes writes"
    return 1
  fi
}
empty_disk() { rm -f /var/stand-fill.* "$GUARD/stand-probe"; }

stamp() { systemctl show --property "$1" --value "$2"; }
rules_came_first() {
  local loaded unit other
  loaded=$(stamp ExecMainExitTimestampMonotonic keel-guard.service)
  [ "$(stamp Result keel-guard.service)" = success ] && [ "$loaded" -gt 0 ] || return 1
  other=$(stamp ActiveEnterTimestampMonotonic network-pre.target)
  echo "keel-guard.service ended at $loaded, network-pre.target came at $other"
  [ "$loaded" -le "$other" ] || return 1
  for unit in systemd-networkd.service ssh.service stand-listen.service keel.service; do
    other=$(stamp ExecMainStartTimestampMonotonic "$unit")
    echo "$unit started at $other"
    [ "$other" -gt 0 ] && [ "$loaded" -le "$other" ] || return 1
  done
}

break_rules() {
  cp -p "$GUARD/current/rules.json" /root/rules.json.kept
  echo broken >"$GUARD/current/rules.nft"
  echo broken >"$GUARD/current/rules.json"
}
mend_rules() { cp -p /root/rules.json.kept "$GUARD/current/rules.json"; }
ready_is_whole() { nft -c -f "$GUARD/current/rules.nft"; }
unit_failed() { [ "$(systemctl is-failed keel-guard.service)" = failed ]; }
problem_is_shown() {
  local listed
  ctl cron.job.run --as "$ADMIN" id=notify.problems.poll >/dev/null || return 1
  sleep 2
  listed=$(ctl notify.problem.list --as "$ADMIN" page=1 pageSize=100) || return 1
  printf '%s\n' "$listed"
  jq -e 'any(.data.data[]; (.key | startswith("guard.problem.")) and .clearedAt == null)' <<<"$listed"
}

trust_proxy() {
  if grep -q '^trusted_proxies:' /etc/keel/config.yaml; then
    sed -i 's|^trusted_proxies:.*|trusted_proxies: [127.0.0.1/32, "::1/128"]|' /etc/keel/config.yaml
  else
    printf 'trusted_proxies: [127.0.0.1/32, "::1/128"]\n' >>/etc/keel/config.yaml
  fi
  systemctl restart keel.service
  eventually 90 answers
}

card_first() {
  ip -6 route add fe80::/64 dev "$1" metric 128
  ip -6 route show fe80::/64
  ip -6 route get "$2" | grep -F " dev $1 "
}
card_no_longer_first() { ip -6 route del fe80::/64 dev "$1" metric 128; }
count_stray_resets() {
  nft add table inet stand_stray
  nft add chain inet stand_stray output '{ type filter hook output priority 0; }'
  nft add rule inet stand_stray output oifname "$1" ip6 daddr "$2" tcp sport 1500 \
    'tcp flags & rst == rst' counter
}
stray_reset_counted() { nft list table inet stand_stray | grep -E 'packets [1-9]'; }
stop_counting_resets() { nft delete table inet stand_stray; }

listen_to_router() {
  local dir=/etc/systemd/network/10-netplan-wire.network.d
  [ -f /run/systemd/network/10-netplan-wire.network ] || return 1
  mkdir -p "$dir"
  printf '%s\n' '[Network]' DHCP=ipv4 IPv6AcceptRA=yes '' '[DHCPv4]' UseRoutes=no UseGateway=no UseDNS=no \
    '' '[IPv6AcceptRA]' RouteMetric=50 >"$dir/stand.conf"
  networkctl reload
  networkctl reconfigure "$1"
}

dhcp_lines_alone() {
  local chain
  chain=$(nft list chain inet keel_guard now) || return 1
  printf '%s\n' "$chain"
  grep -q 'udp sport 67 udp dport 68 accept' <<<"$chain" || return 1
  grep -q 'ip6 saddr fe80::/10 udp dport 546 accept' <<<"$chain" || return 1
  ! grep 'udp dport' <<<"$chain" | grep -v -e 'udp sport 67' -e 'saddr fe80::/10' | grep -Ew '68|546'
}
count_lease_replies() {
  nft delete table inet stand_seen 2>/dev/null || true
  nft add table inet stand_seen
  nft add chain inet stand_seen input '{ type filter hook input priority 10; }'
  nft add chain inet stand_seen input6 '{ type filter hook input priority 10; }'
  nft add rule inet stand_seen input ip saddr "$1" udp sport 67 udp dport 68 ct state new counter
  nft add rule inet stand_seen input6 ip6 saddr fe80::/10 udp sport 547 udp dport 546 \
    ct state new counter
}
deafen() {
  nft add table inet stand_deaf
  nft add chain inet stand_deaf input '{ type filter hook input priority 10; }'
  nft add rule inet stand_deaf input ip saddr "$1" udp sport 67 udp dport 68 counter drop
}
hear_again() { nft delete table inet stand_deaf; }

cluster_on() {
  printf '\ncluster:\n  listen: "[::]:1501"\n  address: "%s:1501"\n' "$1" >>/etc/keel/config.yaml
  systemctl restart keel.service
  eventually 120 answers
}
invite() { ctl cluster.node.invite --as "$ADMIN" name=outside; }
uninvite() { ctl cluster.node.remove --as "$ADMIN" "id=$1" name=outside; }
approve() { ctl cluster.node.approve --as "$ADMIN" "id=$1" "fingerprint=$2"; }
nodes_listen() { [ -n "$(ss -Hltn 'sport = :1501')" ]; }
node_connected() { ss -Htn state established '( sport = :1501 )' | grep -F "$1"; }

console() {
  useradd --create-home --shell /bin/bash --groups sudo person
  printf '%s:%s\n' root "$1" person "$1" | chpasswd
  systemctl start serial-getty@ttyS1.service
}

removed_whole() {
  has_no_table && [ ! -e /etc/systemd/system/keel-guard.service ] \
    && [ ! -e "$GUARD/current" ] && [ ! -e "$GUARD/next" ] && [ ! -e "$GUARD/asked" ]
}
uninstall_keel() { bash bin/deploy/uninstall.sh "$@" --yes </dev/null; }

other_engine() {
  apt-get install -y -q --no-install-recommends docker.io docker-cli fail2ban python3-systemd
  printf '[sshd]\nenabled = true\nbackend = systemd\n' >/etc/fail2ban/jail.local
  systemctl restart fail2ban
  systemctl enable --now docker
  eventually 60 fail2ban-client set sshd banip 203.0.113.7
  eventually 120 docker pull "$MIRROR/nginx:1.27-alpine"
}
ban_list_is_loaded() { grep -q 'table inet f2b-table' <<<"$(nft list tables)"; }
publish_late() { docker run -d --name proxied -p 8301:80 "$MIRROR/nginx:1.27-alpine"; }

journal() {
  nft list ruleset
  ss -Hltnup
  ls -lR "$GUARD"
  journalctl --no-pager -u keel.service -u keel-privileged.service -u keel-guard.service \
    -u keel-containers.service -u ssh.service
}

step=$1
shift
"$step" "$@"
