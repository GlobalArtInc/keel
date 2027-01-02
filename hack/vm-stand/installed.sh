# shellcheck shell=bash
# shellcheck disable=SC2034,SC2154

INTO_VOLUME=(--storage "local=$VOLUME")

installs() {
  local installer=alone/install.sh binary=$PWD/keel.tar.zst
  if [ ! -e "$installer" ]; then
    installer=bin/deploy/install.sh
    binary=$PWD/bin/keel
  fi
  STATUS=0
  SAID=$(bash "$installer" --product vm --binary "$binary" --listen 127.0.0.1:1500 \
    --yes "$@" 2>&1 </dev/null | sed -E 's/(key=)[^[:space:]]+/\1***/') || STATUS=$?
  log "install.sh --product vm $* ended with $STATUS:"
  log "$SAID"
}
is_turned_down() {
  local words=$1
  shift
  installs "$@"
  [ "$STATUS" != 0 ] && says "$words" && says "nothing is installed"
}
commands_make_the_volume() {
  grep -E '^  (apt-get|mkfs\.xfs) ' out/refusal | sed "s|/dev/DISK|$(volume_disk)|" >out/commands
  log "$(cat out/commands)"
  [ "$(wc -l <out/commands)" = 2 ] && bash -e out/commands < <(yes)
}
is_installed_at_once() { installs "${FLAGS[@]}" && [ "$STATUS" = 0 ]; }
reports_a_ready_server() {
  says "setup link:   https://127.0.0.1:1500/setup" && says "  machines:  " \
    && ! says "machines cannot be made yet"
}
notices_who_gets_in() {
  local status=0
  useradd --system --groups libvirt stand-insider || return 1
  asks_the_checks
  row_is access warn || status=1
  userdel stand-insider
  return "$status"
}
lets_go_of_the_first_group() {
  local status=0
  useradd --system --gid libvirt stand-insider || return 1
  asks_the_checks
  row_is access warn || status=1
  usermod --gid nogroup stand-insider || status=1
  asks_the_checks
  row_is access ok || status=1
  userdel stand-insider
  return "$status"
}

TOLD_BY_SSH=
tries_the_password() {
  TOLD_BY_SSH=$(GUEST_PASSWORD=$1 SSH_ASKPASS=$PWD/askpass SSH_ASKPASS_REQUIRE=force \
    ssh -o PreferredAuthentications=password -o PubkeyAuthentication=no \
    -o NumberOfPasswordPrompts=1 -o ConnectTimeout=5 -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "$LOGIN@$ADDRESS" hostname 2>&1 </dev/null)
}
lets_in_with_the_password() {
  local password=$1 name=$2 deadline=$((SECONDS + FOR_A_BOOT))
  cat >askpass <<'END'
#!/bin/sh
printf '%s\n' "$GUEST_PASSWORD"
END
  chmod 0700 askpass
  until tries_the_password "$password" && [ "$TOLD_BY_SSH" = "$name" ]; do
    log "ssh with the password said: $TOLD_BY_SSH"
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 10
  done
}

phase_screen_in() {
  local name=$3 password
  LOGIN=$1 ADDRESS=$2 MACHINE=$4
  IFS= read -r password
  verdict B6 "the machine of the screen" "running, in the panel and in libvirt" "it is not" is_on
  if lets_in_with_the_password "$password" "$name"; then
    ok B7 "SSH from the server into the guest with the password the window showed" "it lets us in"
  else
    fail B7 "SSH from the server into the guest with the password the window showed" \
      "it does not within $FOR_A_BOOT seconds: $(tail -n 1 <<<"$TOLD_BY_SSH" | tr -d '\r')"
  fi
}
phase_screen_gone() {
  MACHINE=$1 ADDRESS=$2
  verdict B10 "the machine after the button" "deleted, without an error" "it is not" is_deleted
  verdict B11 "the server after it" \
    "no description, no rules, no record of the agent and no file among the machines" \
    "something is left" left_nothing_on_the_server
  verdict B12 "its disk" "in the trash" "it is not there" its_disk_is_in_the_trash
  verdict B13 "the panel after it" "no disk, no card and no secrets, the address rests" \
    "something is left" left_nothing_in_the_panel
}

keeps_the_settings() { printf '%s\n' "$NETWORK" "$POOL" "$IMAGE" >settings; }
takes_the_settings() {
  {
    read -r NETWORK
    read -r POOL
    read -r IMAGE
  } <settings
}
is_made_to_run_on() {
  takes_the_settings && creates kept 1024 "$1" && runs || return 1
  keeps_the_console kept
  lets_us_in && is_set_up && boot_of_the_guest && remembers kept
}
writes_down_its_end() {
  guest "printf '%s\n' '[Service]' Type=oneshot RemainAfterExit=yes ExecStart=/bin/true \
    'ExecStop=/bin/cp /proc/sys/kernel/random/boot_id /var/lib/stand-ended' \
    | sudo -n tee /run/systemd/system/stand-ended.service \
    && sudo -n systemctl daemon-reload && sudo -n systemctl start stand-ended.service"
}
went_down_to_the_end() {
  recalls kept || return 1
  [ "$(guest cat /var/lib/stand-ended)" = "$BOOTED" ] \
    && guest sudo -n journalctl --no-pager -o cat -b "${BOOTED//-/}" -n 60 | tee -a "$STAND_LOG" \
    | grep -F 'Reached target poweroff.target'
}
keeps_the_journal_of_the_end() {
  journalctl --no-pager -o short-precise -b -1 _PID=1 + _SYSTEMD_UNIT=keel-vm-guests.service \
    + _SYSTEMD_UNIT=libvirtd.service + _SYSTEMD_UNIT=systemd-logind.service \
    + _SYSTEMD_UNIT=systemd-machined.service | tail -n 600 >out/logs/going-down.log
}
line_of() { grep -nF -- "$1" out/logs/going-down.log | tail -n 1 | cut -d: -f1; }
went_before_the_agent_and_the_panel() {
  local guests agent panel
  guests=$(line_of 'Stopped keel-vm-guests.service')
  agent=$(line_of 'Stopping keel-privileged.service')
  panel=$(line_of 'Stopping keel.service')
  log "the guests at line $guests, the agent at $agent, the panel at $panel"
  [ -n "$guests" ] && [ -n "$agent" ] && [ -n "$panel" ] \
    && [ "$guests" -lt "$agent" ] && [ "$guests" -lt "$panel" ]
}
let_go_of_the_volume_after_them() {
  local guests volume
  guests=$(line_of 'Stopped keel-vm-guests.service')
  volume=$(grep -nF 'Unmounted ' out/logs/going-down.log | grep -F -- "$VOLUME" | tail -n 1 | cut -d: -f1)
  log "the guests at line $guests, the volume at $volume"
  ! grep -F 'Failed unmounting' out/logs/going-down.log | grep -F -- "$VOLUME" \
    && [ -n "$guests" ] && [ -n "$volume" ] && [ "$guests" -lt "$volume" ]
}
phase_before_reboot() {
  verdict R1 "a machine before the server restarts" "it runs, and SSH answers" "it is not so" \
    is_made_to_run_on "$(of_the_catalogue debian-13-x86_64 .minDiskMib)"
  verdict R2 "a service in its guest that writes the boot down when it is stopped" "it runs" \
    "it does not" writes_down_its_end
  leaves_the_consoles
}
phase_after_reboot() {
  keeps_the_journal_of_the_end
  verdict R4 "the machine after a reboot of the server, which nobody started" \
    "running after one start by the panel, the guest has booted anew and SSH answers" \
    "it is not so" runs_again_by_itself kept
  verdict R5 "its guest when the server went down" "it was asked and went off by itself" \
    "its power was cut" went_down_to_the_end
  verdict R6 "what the panel wants of the machine" "that it runs, as before" "something else" \
    is_meant_to_be running
  verdict R7 "the machines when the server went down" "off before the agent and the panel" \
    "it is not so" went_before_the_agent_and_the_panel
  verdict R8 "the volume of the storage when the server went down" \
    "unmounted after the machines were off, at the first try" "it is not so" \
    let_go_of_the_volume_after_them
  leaves_the_consoles
}

phase_install() {
  local least pid
  runs_machines
  remember
  verdict H1 "install.sh with a storage that is not there" "refused, with the commands that make it" \
    "it is not refused, or says something else" is_turned_down "mkfs.xfs -L keel-vm /dev/DISK" \
    "${INTO_VOLUME[@]}"
  printf '%s\n' "$SAID" >out/refusal
  verdict H2 "install.sh with a bridge that is not there" "refused, and it names the bridge" \
    "it is not refused, or says something else" is_turned_down "there is no bridge br0" \
    --bridge br0:untagged
  verdict H3 "the server after both" "nothing has changed" "something has changed" is_unchanged

  verdict L1 "the commands install.sh names for the volume" "they end well" "they do not" \
    commands_make_the_volume
  verdict L2 "the volume after them" "XFS at $VOLUME" "it is not there" is_the_label
  verdict N1 "a bridge br0 without a port, through netplan" "it is there" "it is not" make_the_bridge

  verdict K3 "install.sh alone with an archive, the volume and the bridge" "it ends well" \
    "it does not" is_installed_at_once
  verdict K4 "its report" "the setup link, and nothing is missing for machines" \
    "it says something else" reports_a_ready_server
  tools
  verdict K5 "the panel" "it answers" "it does not" eventually 90 answers
  expect_ready Q
  verdict Q-hold "keel agent check, hold" "ok" "it is not" row_is hold ok
  verdict Q-access "keel agent check, access" "ok" "it is not" row_is access ok
  verdict Q1 "an account put into the group libvirt" "keel agent check warns of it" "it does not" \
    notices_who_gets_in
  verdict Q3 "an account with libvirt as its first group" \
    "keel agent check warns of it, and what it advises helps" "it does not" lets_go_of_the_first_group
  verdict Q2 "keel vm setup with the flags of the installer" "nothing to change" \
    "it says something else" has_nothing_to_change "${FLAGS[@]}"

  ssh-keygen -q -t ed25519 -N '' -C guest -f guest-key
  verdict D1 "the server in the panel" "online, and it takes machines" "it is not" \
    eventually 90 knows_the_server
  verdict D2 "the memory kept for the server" "set" "refused" leaves_memory_to_the_server
  verdict D3 "the storage in the panel" "added and prepared" "it is not" adds_the_storage
  verdict D4 "a network on br0" "made, and the server is ready for it" "it is not" makes_the_network
  verdict D5 "a pool of addresses" "made" "refused" makes_the_pool
  verdict D6 "a customer with the limit of one machine" "one can be created" "it is not so" \
    makes_a_customer_with_one_machine
  verdict E1 "an image of the catalogue, Debian 13" "downloaded and converted" "it is not" \
    brings debian-13-x86_64
  keeps_the_settings
  least=$(of_the_catalogue debian-13-x86_64 .minDiskMib)

  verdict M1 "vm.machine.create" "accepted" "refused" \
    creates first 1024 "$least" "account=$CUSTOMER"
  verdict M2 "the machine" "running, in the panel and in libvirt" "it is not" runs
  keeps_the_console first
  verdict M3 "SSH from the server into the guest with the key of the settings" "it lets us in" \
    "it does not" lets_us_in
  verdict M4 "the name and the address inside the guest" "those of the panel" "others" \
    has_its_name_and_address first
  verdict M5 "the gateway from the guest" "it answers" "it does not" reaches_the_gateway

  verdict Z1 "vm.machine.delete while it runs" "accepted" "refused" is_deleted_while_it_runs
  verdict Z2 "the machine" "deleted, without an error" "it is not" is_deleted
  verdict Z3 "the server after it" \
    "no description, no rules, no record of the agent and no file among the machines" \
    "something is left" left_nothing_on_the_server
  verdict Z4 "its disk" "in the trash" "it is not there" its_disk_is_in_the_trash
  verdict Z5 "the panel after it" "no disk, no card and no secrets, the address rests" \
    "something is left" left_nothing_in_the_panel
  for pid in "${CONSOLES[@]}"; do kill "$pid" 2>/dev/null || true; done
}
