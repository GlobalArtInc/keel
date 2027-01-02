# shellcheck shell=bash
# shellcheck disable=SC2154

SUBNET=10.88.0
SERVER_KEEPS_MIB=1024
MEASURED_MIB=(512 768 1024)
FOR_AN_IMAGE=1500
FOR_A_START=300
FOR_A_BOOT=600
FOR_AN_END=240
SECRETS='ssh-(ed25519|rsa|dss)|ecdsa-|SHA256:|SSH HOST KEY|Fingerprint'
TOLD=
NODE=
CLUSTER=
NETWORK=
POOL=
CUSTOMER=
IMAGE=
MACHINE=
LOGIN=
ADDRESS=
BOOTED=
OPERATIONS=
CONSOLES=()

call() {
  TOLD=$(ctl "$@") || true
  log "$1: $TOLD"
  jq -e '.ok == true' <<<"$TOLD" >/dev/null
}
told() { jq -r "$1" <<<"$TOLD"; }
only_row() { ctl "$1" | jq -e "(.data.data | length) == 1 and (.data.data[0] | $2)" >/dev/null; }
of_the_catalogue() { jq -r --arg id "$1" ".[] | select(.id == \$id) | $2" catalog.json; }
count_of() {
  (cd / && runuser -u postgres -- psql -qtAX -v ON_ERROR_STOP=1 -d keel \
    -c "SELECT count(*) FROM keel.$1 WHERE $2")
}

knows_the_server() {
  call vm.node.list || return 1
  NODE=$(told '.data.data[0].id')
  CLUSTER=$(told '.data.data[0].clusterId')
  call vm.node.check "id=$NODE" && [ "$(told .data.answered)" = true ] \
    && only_row vm.node.list '.state == "online" and .takesMachines'
}
leaves_memory_to_the_server() {
  call vm.node.cluster.edit "id=$CLUSTER" name=stand cpuLevel=x86-64-v2 \
    "reserveMemoryMib=$SERVER_KEEPS_MIB"
}
adds_the_storage() {
  call vm.node.storage.create "cluster=$CLUSTER" name=local \
    && eventually 90 only_row vm.node.storage.list \
      '.clones and .totalMib > 0 and .reason == null and (.canPrepare | not)' \
    && [ -f "$VOLUME/.keel-storage" ]
}
makes_the_network() {
  call vm.network.create "cluster=$CLUSTER" name=lan bridge=br0 audience=everyone || return 1
  NETWORK=$(told .data.id)
  call vm.network.check "id=$NETWORK" && [ "$(told .data.state)" = ready ]
}
makes_the_pool() {
  call vm.address.pool.create "network=$NETWORK" "subnet=$SUBNET.0/24" "gateway=$SUBNET.1" \
    "resolvers=[\"$SUBNET.1\"]" audience=everyone || return 1
  POOL=$(told .data.id)
}
makes_a_customer_with_one_machine() {
  call keel.account.create kind=user || return 1
  CUSTOMER=$(told .data.id)
  call keel.limit.set "account=$CUSTOMER" key=vm.machine.max value=1 && may_create 1
}
may_create() {
  call vm.machine.form "values=$(jq -nc --arg account "$CUSTOMER" '{account: $account}')" \
    changed=account && [ "$(told .data.limits.machines.free)" = "$1" ]
}

delivery() {
  ctl vm.image.list | jq -r --arg id "$IMAGE" '.data.data[] | select(.id == $id) | .delivery'
}
is_settled() { case "$(delivery)" in ready|failed|unsupported) ;; *) return 1 ;; esac; }
brings() {
  IMAGE=
  call vm.image.add from=catalog "catalog=$1" audience=everyone || return 1
  IMAGE=$(told .data.id)
  eventually "$FOR_AN_IMAGE" is_settled || true
  log "the delivery of $1: $(delivery)"
  [ "$(delivery)" = ready ]
}
is_the_file_of_the_list() {
  local file digest
  call vm.image.get "id=$IMAGE" || return 1
  file=$(basename "$(told .data.url)")
  digest=$(told .data.digest)
  [ -f "$VOLUME/images/$digest.qcow2" ] || return 1
  curl -fsSL "$(of_the_catalogue "$1" .sums.url)" | grep -F -- "$digest" | tee -a "$STAND_LOG" \
    | grep -qF -- "$file"
}

creates() {
  local source name=$1 memory=$2 disk=$3
  shift 3
  MACHINE=
  source=$(jq -nc --arg image "$IMAGE" '{kind: "image", image: $image}')
  call vm.machine.create "source=$source" "name=$name" vcpu=1 "memoryMib=$memory" \
    "diskMib=$disk" "network=$NETWORK" "pool4=$POOL" "keys=$(cat guest-key.pub)" password=false \
    "$@" || return 1
  MACHINE=$(told .data.id)
  LOGIN=$(told .data.login)
  ADDRESS=$(ctl vm.machine.list \
    | jq -r --arg id "$MACHINE" '.data.data[] | select(.id == $id) | .address')
  log "$name is $MACHINE at $ADDRESS"
}
card() { ctl vm.machine.get "id=$1"; }
is_told() { card "$1" | jq -e "$2" >/dev/null; }
runs() {
  eventually "$FOR_A_START" is_told "$MACHINE" '.data.operation == null' || true
  call vm.machine.get "id=$MACHINE" && [ "$(told .data.state)" = running ] \
    && [ "$(virsh domstate "keel-$MACHINE" | xargs)" = running ]
}
keeps_the_console() {
  local terminal
  terminal=$(virsh ttyconsole "keel-$MACHINE") || return 0
  timeout 3600 cat "$terminal" 2>/dev/null </dev/null \
    | grep --line-buffered -avE "$SECRETS" >"out/logs/console-$1.log" 2>/dev/null &
  CONSOLES+=("$!")
}
guest() {
  ssh -n -i guest-key -o BatchMode=yes -o ConnectTimeout=5 -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "$LOGIN@$ADDRESS" "$@"
}
lets_us_in() { eventually "$FOR_A_BOOT" guest true 2>/dev/null; }
has_its_name_and_address() {
  [ "$(guest hostname)" = "$1" ] \
    && guest ip -4 -o address show dev eth0 | tee -a "$STAND_LOG" | grep -qF " $ADDRESS/24 "
}
is_set_up() {
  local said
  said=$(guest cloud-init status --wait --long) || true
  log "$said"
  grep -qx 'extended_status: done' <<<"$said"
}
reaches_the_gateway() { guest ping -c 3 -W 2 "$SUBNET.1"; }
has_its_rules() { nft list table bridge keel_vm | grep -F "$MACHINE"; }
keeps_no_secret() {
  [ "$(count_of vm_machine_secret "machine_id = '$MACHINE'")" = 0 ] \
    && [ "$(state_of "$ADDRESS")" = bound ]
}
state_of() {
  ctl vm.address.list | jq -r --arg ip "$1" '.data.data[] | select(.ip == $ip) | .state'
}

boot_of_the_guest() {
  BOOTED=$(guest cat /proc/sys/kernel/random/boot_id) || return 1
  log "the guest runs with the boot $BOOTED"
  [ -n "$BOOTED" ]
}
is_off() {
  is_told "$MACHINE" '.data.state == "stopped" and .data.operation == null' \
    && [ "$(virsh domstate "keel-$MACHINE" | xargs)" = "shut off" ]
}
went_off() {
  local status=0
  eventually "$FOR_AN_END" is_off || status=1
  card "$MACHINE" >>"$STAND_LOG" || true
  log "libvirt says $(virsh domstate "keel-$MACHINE" --reason | xargs)"
  return "$status"
}
is_stopped_by_the_panel() {
  boot_of_the_guest && guest sync || return 1
  call vm.machine.stop "id=$MACHINE" && went_off || return 1
  if guest true; then return 1; fi
}
operations_of_it() { count_of vm_operation "machine_id = '$MACHINE'"; }
switches_itself_off() {
  local operations
  boot_of_the_guest && guest sudo -n true || return 1
  is_told "$MACHINE" '.data.state == "running" and .data.operation == null' || return 1
  operations=$(operations_of_it) || return 1
  guest sudo -n poweroff || log "the guest ended the session with $?"
  went_off && eventually "$FOR_AN_END" is_meant_to_be_off \
    && [ "$(operations_of_it)" = "$operations" ]
}
is_meant_to_be() { [ "$(count_of vm_machine "id = '$MACHINE' AND want = '$1'")" = 1 ]; }
is_meant_to_be_off() { is_meant_to_be stopped; }
is_started_again() {
  local before=$BOOTED
  call vm.machine.start "id=$MACHINE" && runs || return 1
  keeps_the_console "$1"
  lets_us_in && boot_of_the_guest && [ "$BOOTED" != "$before" ]
}
has_no_operation() { is_told "$MACHINE" '.data.operation == null'; }
is_changed_and_still_runs() {
  local before=$BOOTED
  eventually "$FOR_AN_END" has_no_operation || true
  call vm.machine.get "id=$MACHINE" \
    && jq -e '.data | .state == "running" and .previousError == null' <<<"$TOLD" >/dev/null \
    && boot_of_the_guest && [ "$BOOTED" = "$before" ]
}
has_a_disk_of() {
  local bytes
  bytes=$(guest lsblk -bdno SIZE /dev/vda | xargs)
  log "the disk in the guest has $bytes bytes"
  [ "$bytes" = $(($1 * 1024 * 1024)) ]
}
has_processors_and_memory() {
  local processors memory
  processors=$(guest nproc) || return 1
  memory=$(guest awk "'/^MemTotal:/ { print int(\$2 / 1024) }'" /proc/meminfo) || return 1
  log "the guest has $processors processors and $memory MiB"
  [ "$processors" = "$1" ] && [ "$memory" -gt "$2" ] && [ "$memory" -le "$3" ]
}
grows_its_disk() {
  call vm.disk.grow "id=$MACHINE" "sizeMib=$1" && is_changed_and_still_runs && has_a_disk_of "$1"
}
is_edited_while_it_runs() {
  call vm.machine.edit "id=$MACHINE" vcpu=2 memoryMib=1536 && is_changed_and_still_runs \
    && is_told "$MACHINE" '.data.restartNeeded' && has_processors_and_memory 1 512 1024
}
is_restarted_with_its_new_size() {
  local before=$BOOTED
  call vm.machine.restart "id=$MACHINE" && runs || return 1
  keeps_the_console first-after-edit
  lets_us_in && boot_of_the_guest && [ "$BOOTED" != "$before" ] \
    && is_told "$MACHINE" '.data.restartNeeded | not' \
    && has_processors_and_memory 2 1024 1536 && has_a_disk_of "$1"
}

remembers() {
  local operations
  operations=$(operations_of_it) || return 1
  printf '%s\n' "$MACHINE" "$LOGIN" "$ADDRESS" "$BOOTED" "$operations" >"$1.machine"
}
recalls() {
  {
    read -r MACHINE
    read -r LOGIN
    read -r ADDRESS
    read -r BOOTED
    read -r OPERATIONS
  } <"$1.machine"
}
is_made_and_stopped() {
  creates off 512 "$1" && runs || return 1
  call vm.machine.stop "id=$MACHINE" && went_off && is_meant_to_be_off && remembers off
}
runs_before_the_reboot() {
  MACHINE=$1 LOGIN=$2 ADDRESS=$3
  is_on && boot_of_the_guest && remembers debian
}
is_on() {
  is_told "$MACHINE" '.data.state == "running" and .data.operation == null' \
    && [ "$(virsh domstate "keel-$MACHINE" | xargs)" = running ]
}
starts_of_the_panel() {
  count_of vm_operation \
    "machine_id = '$MACHINE' AND kind = 'start' AND state = 'done' AND principal IS NULL"
}
runs_again_by_itself() {
  local before
  recalls "$1" || return 1
  before=$BOOTED
  eventually "$FOR_A_START" is_on || return 1
  keeps_the_console "$1-after-the-reboot"
  lets_us_in && boot_of_the_guest && [ "$BOOTED" != "$before" ] \
    && [ "$(operations_of_it)" = $((OPERATIONS + 1)) ] && [ "$(starts_of_the_panel)" = 1 ]
}
is_nothing_left_to_start() {
  [ "$(count_of vm_machine "deleted_at IS NULL AND want = 'running' AND state <> 'running'")" = 0 ] \
    && [ "$(count_of vm_operation "ended_at IS NULL")" = 0 ]
}
all_run_that_are_meant_to() {
  local wanted
  eventually "$FOR_A_START" is_nothing_left_to_start || return 1
  wanted=$(count_of vm_machine "deleted_at IS NULL AND want = 'running'") || return 1
  virsh list --name
  [ "$wanted" -ge 2 ] && [ "$(virsh list --name | grep -c '^keel-')" = "$wanted" ]
}
is_still_off() {
  recalls off && is_off && is_meant_to_be_off && [ "$(operations_of_it)" = "$OPERATIONS" ]
}

has_a_disk() { compgen -G "$VOLUME/machines/$MACHINE/*/*.qcow2"; }
agent_is() { systemctl kill --signal="$1" keel-privileged.service; }
is_cancelled_with_its_disk_there() {
  local deadline status=0
  creates second 512 "$1" || return 1
  deadline=$((SECONDS + 120))
  until has_a_disk; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 0.02
  done
  agent_is STOP
  call vm.machine.get "id=$MACHINE" || true
  call vm.machine.cancel "id=$MACHINE" || status=1
  agent_is CONT
  return "$status"
}
is_taken_back() {
  eventually 180 is_told "$MACHINE" '.data.deletedAt != null' || true
  call vm.machine.get "id=$MACHINE" \
    && jq -e '.data | .deletedAt != null and .state == "stopped" and .operation == null
      and .previousError == null' <<<"$TOLD"
}
is_deleted_while_it_runs() {
  may_create 0 && runs && has_its_rules && has_a_disk || return 1
  call vm.machine.delete "id=$MACHINE"
}
is_not_found() {
  local answer
  answer=$(as_keel ctl vm.machine.get "id=$1" --out json 2>&1) || true
  log "vm.machine.get: $answer"
  jq -e '.error.code == "not_found"' <<<"$answer" >/dev/null
}
is_deleted() {
  eventually 180 is_not_found "$MACHINE" && [ "$(count_of vm_operation \
    "machine_id = '$MACHINE' AND kind = 'delete' AND state = 'done' AND step = 'drop'")" = 1 ]
}
its_disk_is_in_the_trash() { find "$VOLUME/trash" -ipath "*$MACHINE*" -name '*.qcow2' | grep .; }
left_nothing_on_the_server() {
  local left
  left=$(
    virsh list --all --name | grep -F "$MACHINE"
    find "$VOLUME/machines" "$VOLUME/work" /var/lib/keel-agent/vm/machines -iname "*$MACHINE*"
    find "$VOLUME/work" -mindepth 1
    nft list table bridge keel_vm | grep -F "$MACHINE"
  ) || true
  log "left on the server: $left"
  log "in the trash: $(ls "$VOLUME/trash")"
  [ -z "$left" ] && [ -d "$VOLUME/machines" ] && [ -d "$VOLUME/work" ] \
    && [ -d /var/lib/keel-agent/vm/machines ]
}
left_nothing_in_the_panel() {
  local table
  for table in vm_disk vm_interface vm_machine_secret; do
    [ "$(count_of "$table" "machine_id = '$MACHINE'")" = 0 ] || return 1
  done
  [ "$(state_of "$ADDRESS")" = resting ]
}

measures() {
  local number=$1 entry=$2 name=$3 what disk memory began
  what=$(of_the_catalogue "$entry" .name)
  call vm.image.get "id=$IMAGE" || true
  disk=$(told .data.minDiskMib)
  for memory in "${MEASURED_MIB[@]}"; do
    began=$SECONDS
    if ! creates "$name-$memory" "$memory" "$disk" || ! runs; then
      fail "$number" "$what with $memory MiB" "it was not made: $(told '.data.state // .error.key')"
      continue
    fi
    keeps_the_console "$name-$memory"
    if lets_us_in; then
      began=$((SECONDS - began))
      if ! is_set_up; then
        note "$number" "$what with $memory MiB" \
          "SSH after $began seconds, cloud-init is not done without an error"
        continue
      fi
      guest cat /proc/meminfo >"out/logs/memory-$name-$memory.log" || true
      note "$number" "$what with $memory MiB" "SSH after $began seconds, $(guest free -m \
        | awk '$1 == "Mem:" { print $7 " of " $2 " MiB available" }')"
      return 0
    fi
    note "$number" "$what with $memory MiB" \
      "no SSH within $FOR_A_BOOT seconds, libvirt says $(virsh domstate "keel-$MACHINE" --reason | xargs)"
  done
  return 1
}
measured() {
  if measures "$@"; then
    ok "$1" "the least memory it starts with" "measured"
  else
    fail "$1" "the least memory it starts with" "it starts with none of ${MEASURED_MIB[*]} MiB"
  fi
}

first_answers() {
  LOGIN=$1 ADDRESS=$2 guest true
}

phase_machine() {
  local first_login first_address first_machine debian debian_login debian_address least
  runs_machines
  tools
  run_fact apt-get install -y -q --no-install-recommends curl openssh-client
  verdict K3 "install.sh with the product vm, before there is a volume or a bridge" \
    "the panel answers" "it does not" install_keel vm
  make_the_volume
  verdict N1 "a bridge br0 without a port, through netplan" "it is there" "it is not" make_the_bridge
  verdict Q1 "keel vm setup with the volume and the bridge" "it ends well" "it does not" \
    ends_well "${FLAGS[@]}"
  expect_ready Q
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
  verdict E2 "its digest" "the one in the list of Debian, and the file is in the storage" \
    "it is not so" is_the_file_of_the_list debian-13-x86_64
  least=$(of_the_catalogue debian-13-x86_64 .minDiskMib)

  verdict M1 "vm.machine.create" "accepted" "refused" \
    creates first 1024 "$least" "account=$CUSTOMER"
  verdict M2 "the machine" "running, in the panel and in libvirt" "it is not" runs
  keeps_the_console first
  first_login=$LOGIN first_address=$ADDRESS first_machine=$MACHINE
  verdict M3 "its process" "of the user libvirt-qemu, confined by AppArmor" "it is not" \
    is_guarded "keel-$MACHINE"
  verdict M4 "SSH from the server into the guest with the key of the settings" "it lets us in" \
    "it does not" lets_us_in
  verdict M5 "the name and the address inside the guest" "those of the panel" "others" \
    has_its_name_and_address first
  verdict M6 "cloud-init in the guest" "done, without an error" "it is not" is_set_up
  verdict M7 "the gateway from the guest" "it answers" "it does not" reaches_the_gateway
  verdict M8 "the rules of the network for the machine" "there" "they are not" has_its_rules
  verdict M9 "the panel after the start" "the address is bound, the secrets are deleted" \
    "it is not so" keeps_no_secret

  verdict P1 "vm.machine.stop" "off, in the panel and in libvirt, and SSH does not answer" \
    "it is not so" is_stopped_by_the_panel
  verdict P2 "vm.machine.start after it" "the guest has booted anew and SSH answers" \
    "it is not so" is_started_again first-after-stop
  verdict P3 "poweroff inside the guest" \
    "the panel shows by itself that the machine is off and is to stay so" \
    "it is not so" switches_itself_off
  verdict P4 "vm.machine.start after it" "the guest has booted anew and SSH answers" \
    "it is not so" is_started_again first-after-poweroff

  verdict G1 "vm.disk.grow while it runs" "the guest sees the new size in the same boot" \
    "it is not so" grows_its_disk $((least + 1024))
  verdict G2 "vm.machine.edit to 2 vCPUs and 1536 MiB while it runs" \
    "the panel asks for a restart, and the guest has what it had" "it is not so" \
    is_edited_while_it_runs
  verdict G3 "vm.machine.restart after it" \
    "the guest has booted anew with 2 processors, more memory and the bigger disk" \
    "it is not so" is_restarted_with_its_new_size $((least + 1024))

  verdict X1 "vm.machine.cancel of a second machine whose disk is made" "accepted" "refused" \
    is_cancelled_with_its_disk_there "$least"
  verdict X2 "the second machine" "deleted, without an error" "it is not" is_taken_back
  verdict X3 "the server after it" \
    "no file of it among the machines, nothing in work and no record of the agent" \
    "something is left" left_nothing_on_the_server
  verdict X4 "the panel after it" "no disk, no card and no secrets, the address rests" \
    "something is left" left_nothing_in_the_panel
  verdict X5 "the first machine" "it answers still" "it does not" \
    first_answers "$first_login" "$first_address"

  MACHINE=$first_machine ADDRESS=$first_address
  verdict Z1 "vm.machine.delete of the first machine while it runs" "accepted" "refused" \
    is_deleted_while_it_runs
  verdict Z2 "the first machine" "deleted, without an error" "it is not" is_deleted
  verdict Z3 "the server after it" \
    "no description, no rules, no record of the agent and no file among the machines" \
    "something is left" left_nothing_on_the_server
  verdict Z4 "its disk" "in the trash" "it is not there" its_disk_is_in_the_trash
  verdict Z5 "the panel after it" "no disk, no card and no secrets, the address rests" \
    "something is left" left_nothing_in_the_panel
  verdict Z6 "the limit of the customer" "one machine can be created again" "it is not so" \
    may_create 1

  measured Y1 debian-13-x86_64 debian
  debian=$MACHINE debian_login=$LOGIN debian_address=$ADDRESS
  verdict R1 "vm.machine.stop of another machine, before the server restarts" \
    "off, in the panel and in libvirt" "it is not so" is_made_and_stopped "$least"
  verdict E3 "an image of the catalogue, AlmaLinux 10" "downloaded and converted" "it is not" \
    brings almalinux-10-x86_64
  verdict E4 "its digest" "the one in the list of AlmaLinux, and the file is in the storage" \
    "it is not so" is_the_file_of_the_list almalinux-10-x86_64
  measured Y2 almalinux-10-x86_64 almalinux

  verdict R2 "the machine of Debian before the server restarts" "it runs, and SSH answers" \
    "it is not so" runs_before_the_reboot "$debian" "$debian_login" "$debian_address"
  leaves_the_consoles
}
phase_machine_rebooted() {
  verdict R4 "the server in the panel after a reboot" "online, and it takes machines" \
    "it is not" eventually 180 knows_the_server
  verdict R5 "the machine of Debian, which nobody started" \
    "running after one start by the panel, the guest has booted anew and SSH answers" \
    "it is not so" runs_again_by_itself debian
  verdict R6 "every other machine that is meant to run" "running, in the panel and in libvirt" \
    "it is not so" all_run_that_are_meant_to
  verdict R7 "the machine that was off before the reboot" "off, with no operation of its own" \
    "it is not so" is_still_off
  leaves_the_consoles
}
leaves_the_consoles() {
  local pid
  for pid in "${CONSOLES[@]}"; do kill "$pid" 2>/dev/null || true; done
}
is_guarded() { belongs_to_the_user_of_qemu "$1" && is_confined "$1"; }
