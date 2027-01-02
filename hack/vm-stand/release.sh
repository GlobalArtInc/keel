# shellcheck shell=bash
# shellcheck disable=SC2154,SC2034

BEFORE=0.8.0-rc.100
AFTER=0.8.0-rc.101
KIT=/srv/upgrade
CONFIG=/etc/keel/config.yaml
UPDATE_DROP_IN=/etc/systemd/system/keel-update.service.d

hide_keys() { sed -E 's/(key=)[^[:space:]"]+/\1***/g'; }
panel_ready() { [ "$(curl -ks -o /dev/null -w '%{http_code}' https://127.0.0.1:1500/readyz)" = 200 ]; }
version_is() { [ "$("$KEEL" --version)" = "keel $1" ]; }
products_now() { as_keel product list; }
vm_is_enabled() { products_now | grep -qE '^vm[[:space:]]+enabled'; }
vm_is_not_enabled() { ! vm_is_enabled; }

state() {
  echo '# enabled units'
  systemctl list-unit-files --no-legend --no-pager --state=enabled,enabled-runtime | awk '{print $1}' | LC_ALL=C sort
  echo '# running services'
  systemctl list-units --type=service --state=running --no-legend --plain --no-pager | awk '{print $1}' \
    | { grep -vE '^(user@|apt-daily|packagekit|fwupd|systemd-hostnamed|systemd-timedated|stand-)' || true; } | LC_ALL=C sort
  echo '# active sockets, paths and timers'
  systemctl list-units --type=socket,path,timer --state=active --no-legend --plain --no-pager \
    | awk '{print $1}' | LC_ALL=C sort
  echo '# listening'
  ss -Hlntu | awk '{print $1, $5}' | LC_ALL=C sort -u
  echo '# packages'
  dpkg-query -W -f '${Package} ${Version}\n' | LC_ALL=C sort
  echo '# accounts and groups'
  cut -d: -f1 /etc/passwd /etc/group | LC_ALL=C sort -u
}
differences() { { diff "out/$1" <(state) || true; } | { grep '^[<>]' || true; } | xargs; }
is_as() {
  state >out/state-now
  diff "out/$1" out/state-now
}
rows_of_all() {
  { timeout 60 "$KEEL" agent check --stage running --json 2>>"$STAND_LOG" || true; } \
    | jq -c '[.checks[] | [.product, .id, .status]] | sort'
}
rows_are_as_before() {
  rows_of_all >out/rows-now
  log "agent check before: $(cat out/rows-before)"
  log "agent check now:    $(cat out/rows-now)"
  cmp out/rows-before <(jq -c 'map(select(.[0] != "vm"))' out/rows-now)
}
check_ends_with() {
  local status=0
  timeout 60 "$KEEL" agent check --stage running >out/logs/agent-check.log 2>&1 || status=$?
  printf 'ends with %s; rows of vm: %s' "$status" "$(rows_of_all | jq -c '[.[] | select(.[0] == "vm")]')"
}
guests_state() {
  printf '%s, %s' "$(systemctl is-enabled keel-vm-guests.service 2>/dev/null || true)" \
    "$(systemctl is-active keel-vm-guests.service || true)"
}
guests_are_off() {
  log "keel-vm-guests: $(guests_state)"
  ! systemctl is-enabled --quiet keel-vm-guests.service \
    && ! systemctl is-active --quiet keel-vm-guests.service
}
nothing_of_the_machines() {
  ! { dpkg-query -W -f '${Package} ${db:Status-Abbrev}\n' 'libvirt*' 'qemu-system*' 2>/dev/null | grep ' ii'; } \
    && [ ! -e /var/lib/keel-vm ] && [ ! -e /etc/apt/sources.list.d/keel-vm.sources ] \
    && cmp out/policy-before "$POLICY"
}

installs_before() {
  bash "$KIT/install-before.sh" --product dns,panel --listen 127.0.0.1:1500 --yes --channel beta \
    --version "$BEFORE" --channel-url http://127.0.0.1:8475 --insecure-rehearsal-channel 2>&1 \
    | hide_keys >>"$STAND_LOG"
}
serves() {
  systemd-run --quiet --collect --unit="$1" /usr/bin/python3 -I -m http.server --bind 127.0.0.1 \
    --directory "$2" "$3" && eventually 30 curl -fsS -o /dev/null "http://127.0.0.1:$3/"
}
phase_upgrade_before() {
  runs_machines
  tools
  run_fact apt-get install -y -q --no-install-recommends curl openssh-client
  rm -rf "$KIT"
  cp -r upgrade "$KIT"
  chmod -R a+rX "$KIT"
  serves stand-before "$KIT/before" 8475
  verdict UP1 "install.sh of keel $BEFORE with dns and panel on a clean server" "it ends well" \
    "it does not" installs_before
  systemctl stop stand-before.service
  sed -i '/^update:$/,/^  insecure_rehearsal_channel: true$/d' "$CONFIG"
  systemctl restart keel.service
  eventually 120 answers
  verdict UP2 "the installed version" "$BEFORE" "another one" version_is "$BEFORE"
}

update_is_seen() {
  local said
  said=$(as_keel update check --out json) || return 1
  log "$said"
  jq -e --arg to "$AFTER" '.data.available == $to and .data.allowed' <<<"$said"
}
update_is_applied() {
  local said
  said=$(as_keel update apply --wait --out json) || return 1
  log "$said"
  jq -e '.data.state == "done"' <<<"$said"
}
is_updated() {
  local pid
  pid=$(systemctl show --value --property MainPID keel.service)
  version_is "$AFTER" && [ "$(readlink "/proc/$pid/exe")" = "/opt/keel/versions/$AFTER/keel" ] \
    && [ "$(systemctl is-active keel-update.service)" = inactive ] \
    && systemctl is-active --quiet keel-privileged.service && panel_ready
}
phase_upgrade_update() {
  eventually 120 answers
  sleep 30
  state >out/state-before
  ls /etc/systemd/system | { grep '^keel' || true; } >out/units-before
  cp "$POLICY" out/policy-before
  rows_of_all >out/rows-before
  products_now >out/products-before
  date +%s >out/updated-at
  cp -p "$CONFIG" out/config-before
  serves stand-channel "$KIT/channel" 8099
  printf 'update: { channel_url: http://127.0.0.1:8099/, insecure_rehearsal_channel: true }\n' >>"$CONFIG"
  systemctl restart keel.service
  eventually 120 answers
  mkdir -p "$UPDATE_DROP_IN"
  cat >"$UPDATE_DROP_IN/stand.conf" <<EOF
[Service]
ExecStart=
ExecStart=$KEEL privileged update --from-request --channel-url http://127.0.0.1:8099/ --insecure-rehearsal-channel --release-key $KIT/release.pub
EOF
  systemctl daemon-reload
  verdict UP3 "keel update check of $BEFORE" "offers $AFTER and allows it" "it does not" update_is_seen
  verdict UP4 "keel update apply --wait" "the task ends done" "it does not" update_is_applied
  verdict UP5 "the server after it" "runs $AFTER, ready, the agent is up" "it does not" \
    eventually 300 is_updated
  journalctl -u keel-update.service --no-pager -o cat | hide_keys >out/logs/update.log
  cat out/config-before >"$CONFIG"
  rm -r "$UPDATE_DROP_IN"
  systemctl daemon-reload
  systemctl stop stand-channel.service
  systemctl restart keel.service
  eventually 120 answers
}
phase_upgrade_after() {
  sleep 30
  verdict UP6 "enabled units, running services, sockets, listening ports, packages and accounts" \
    "as before the update" "something differs: $(differences state-before)" is_as state-before
  ls /etc/systemd/system | { grep '^keel' || true; } >out/units-after
  note UP7 "unit files of keel the update added" \
    "$(comm -13 out/units-before out/units-after | xargs)"
  verdict UP8 "keel-vm-guests.service after the update" "$(guests_state)" "it is on: $(guests_state)" \
    guests_are_off
  verdict UP9 "nothing of the machines after the update" \
    "no package of libvirt or QEMU, no /var/lib/keel-vm, no source of apt, agent.yaml byte for byte" \
    "something is there" nothing_of_the_machines
  verdict UP10 "keel agent check, the rows of the other parts" "the same rows and statuses as before" \
    "rows differ" rows_are_as_before
  note UP10a "keel agent check after the update, vm not enabled" "$(check_ends_with)"
  products_now >out/products-after
  log "products before: $(cat out/products-before)"
  log "products after: $(cat out/products-after)"
  verdict UP11 "the product vm after the update" \
    "$({ grep -E '^vm[[:space:]]' out/products-after || echo 'not listed'; } | xargs)" "it is enabled" \
    vm_is_not_enabled
  journalctl --since="@$(cat out/updated-at)" -u keel.service -u keel-privileged.service --no-pager -o cat \
    | hide_keys >out/logs/after-update-journal.log
  note UP12 "lines with WARN or ERROR in the journals of the panel and the agent since the update" \
    "$(grep -cE '(WARN|ERROR)' out/logs/after-update-journal.log || true)"
  state >out/state-after
}
after_the_reboot() { is_as state-after && guests_are_off; }
phase_upgrade_rebooted() {
  eventually 180 answers
  sleep 45
  verdict UP13 "the server after a reboot on $AFTER, without machines" \
    "the same services, ports and packages, keel-vm-guests off" \
    "something differs: $(differences state-after); keel-vm-guests $(guests_state)" after_the_reboot
}

rolls_back() {
  "$1" privileged update --release-key "$KIT/release.pub" rollback 2>&1 | hide_keys >>"$STAND_LOG"
}
returns_to_before() {
  rolls_back "$KEEL" && eventually 120 panel_ready && version_is "$BEFORE" && eventually 60 answers
}
returns_to_after() {
  rolls_back "/opt/keel/versions/$AFTER/keel" && eventually 120 panel_ready && version_is "$AFTER" \
    && eventually 60 answers
}
phase_upgrade_rollback() {
  cp "$KIT/channel/versions/$BEFORE/manifest.json" "/opt/keel/versions/$BEFORE/manifest.json"
  verdict UP14 "keel privileged update rollback, vm never enabled" "$BEFORE serves again" "it does not" \
    returns_to_before
  verdict UP15 "rollback once more" "$AFTER serves again" "it does not" returns_to_after
}

machines_answer() { vm_is_enabled && ctl vm.node.list | jq -e '.ok'; }
enables_vm() {
  as_keel product enable vm
  eventually 180 machines_answer
}
phase_upgrade_enable() {
  eventually 120 answers
  verdict UP16 "keel product enable vm on the updated server" \
    "the panel restarts by itself and answers vm.node.list" "it does not" enables_vm
  sleep 30
  verdict UP17 "the server after enabling alone, before keel vm setup" \
    "the same services, ports and packages, keel-vm-guests off" \
    "something differs: $(differences state-after); keel-vm-guests $(guests_state)" after_the_reboot
  note UP17a "keel agent check of vm after enabling" \
    "$(rows_of_all | jq -c '[.[] | select(.[0] == "vm")]')"
}
still_serves_the_rest() {
  local unit
  for unit in keel.service keel-privileged.service named.service nginx.service postfix.service \
    dovecot.service mariadb.service; do
    systemctl is-active "$unit" || return 1
  done
}
phase_upgrade_machine() {
  install_keel() { eventually 90 answers; }
  K3_WHAT="the panel with vm enabled after the update, before there is a volume or a bridge"
  phase_machine
  verdict UP18 "panel, agent, bind, nginx, postfix, dovecot and MariaDB beside the machines" "active" \
    "one is not" still_serves_the_rest
  note UP18a "keel-vm-guests.service after keel vm setup" "$(guests_state)"
}
phase_upgrade_back() {
  local said=started back
  rolls_back "$KEEL" || said="the rollback command failed"
  if eventually 90 panel_ready; then
    said="$said: $("$KEEL" --version) is ready; vm in its product list: $({ products_now 2>&1 | grep -E '^vm[[:space:]]' || echo none; } | xargs)"
  else
    said="$said: $("$KEEL" --version) is not ready after 90 s: $(journalctl -u keel.service --no-pager -o cat -n 5 | hide_keys | tr '\n' ' ')"
  fi
  journalctl -u keel.service --no-pager -o cat -n 80 | hide_keys >out/logs/rolled-back-with-vm.log
  note UP19 "rollback to $BEFORE with vm enabled and a machine" "$said"
  if returns_to_after; then back="it serves again"; else back="it does not serve"; fi
  note UP19a "and back to $AFTER" "$back"
  eventually 120 answers
  said=$(as_keel product disable vm 2>&1 | tr '\n' ' ') || said="refused: $said"
  note UP19b "keel product disable vm on $AFTER, with a machine" "$said"
  eventually 180 vm_is_off_and_answers || true
  said=started
  rolls_back "$KEEL" || said="the rollback command failed"
  if eventually 90 panel_ready; then
    said="$said: $("$KEEL" --version) is ready"
  else
    said="$said: $("$KEEL" --version) is not ready after 90 s: $(journalctl -u keel.service --no-pager -o cat -n 5 | hide_keys | tr '\n' ' ')"
  fi
  note UP19c "rollback to $BEFORE after keel product disable vm" "$said"
  if returns_to_after; then back="it serves again"; else back="it does not serve"; fi
  note UP19d "and back to $AFTER" "$back"
}
vm_is_off_and_answers() { vm_is_not_enabled && answers; }
