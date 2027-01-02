#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

keel=${1:-}
problems=0
scripts=(deploy/install.sh deploy/uninstall.sh hack/check-install.sh hack/update-vm.sh hack/backup-vm.sh hack/install-vm.sh hack/host-vm.sh hack/dns-vm.sh hack/panel-vm.sh hack/peers-vm.sh)
units=(keel.service keel-privileged.service keel-update.path keel-update.service)
enabled_units=(keel.service keel-privileged.service keel-update.path)

usage() {
  echo "usage: hack/check-install.sh [path/to/keel]" >&2
  echo "  without a path the binary is built with cargo build -p keel-bin" >&2
}

problem() {
  echo "problem: $1" >&2
  problems=$((problems + 1))
}

check() {
  local name=$1
  shift
  if "$@"; then
    echo "ok: $name"
  else
    problem "$name"
  fi
}

prints_usage() {
  local script=$1 out
  out=$(bash "$script" --help) || return 1
  [[ $out == usage:* ]]
}

lists_subcommand() {
  local help=$1 name=$2
  grep -qE "^  $name( |$)" <<<"$help"
}

lists_flag() {
  local help=$1 flag=$2
  grep -qE "^\s+(-[a-zA-Z], )?$flag( |$)" <<<"$help"
}

function_is_defined() {
  grep -rqF --include='*.rs' "\"$1\"" crates products
}

sample_config_parses() {
  local err
  if err=$("$keel" --config deploy/config-sample.yaml migrate 2>&1 >/dev/null); then
    return 0
  fi
  if grep -qE 'config-sample.yaml|not valid configuration|is unusable|could not read' <<<"$err"; then
    echo "  $err" >&2
    return 1
  fi
}

case "${keel:-}" in
  -h|--help) usage; exit 0 ;;
esac

for script in "${scripts[@]}"; do
  check "bash -n $script" bash -n "$script"
  check "$script is executable" test -x "$script"
done

if command -v shellcheck >/dev/null 2>&1; then
  check "shellcheck" shellcheck -s bash -S warning "${scripts[@]}"
else
  echo "shellcheck is not installed; skipped"
fi

check "install.sh --help prints the usage and exits 0" prints_usage deploy/install.sh
check "uninstall.sh --help prints the usage and exits 0" prints_usage deploy/uninstall.sh
check "the sample config carries every key of the kernel" test "$(grep -cE '^(listen|socket|data_dir|database|tls|trusted_proxies|log):' deploy/config-sample.yaml)" = "7"
check "install.sh needs curl" grep -qE '^\s+need .*\bcurl\b' deploy/install.sh
check "install.sh tries a download again" grep -qF -- '--connect-timeout 15 --retry 3 --retry-delay 2 --retry-connrefused' deploy/install.sh
check "install.sh installs curl when it is absent" grep -qE 'packages\+=\(curl ca-certificates\)' deploy/install.sh
check "install.sh installs openssl when it is absent" grep -qE 'packages\+=\(openssl\)' deploy/install.sh
check "install.sh runs its main when executed or piped, not when sourced" grep -qF 'if [ -z "${BASH_SOURCE[0]:-}" ] || [ "${BASH_SOURCE[0]}" = "$0" ]; then' deploy/install.sh
check "install.sh refuses a shell that is not bash with the bash line" grep -qF 'echo "install.sh runs under bash: curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product <id>" >&2' deploy/install.sh
check "install.sh piped into bash reaches its argument parsing" test "$(bash -s -- --product demo --listen nonsense <deploy/install.sh 2>&1 || true)" = 'install.sh: --listen must be <ipv4>:<port> or [<ipv6>]:<port>, not "nonsense"'
check "install.sh piped into bash as a non-root user stops at the root check" test "$(bash -s -- --product demo --yes <deploy/install.sh 2>&1 | tail -n 1 || true)" = 'install.sh: run as root'

check "install.sh embeds one release key line" test "$(grep -cE "^RELEASE_KEY='ed25519 [A-Za-z0-9+/]{43}= [^']*'$" deploy/install.sh)" = "1"
check "the embedded release key is the committed public key" test "$(sed -nE "s/^RELEASE_KEY='(.*)'$/\1/p" deploy/install.sh)" = "$(head -n 1 crates/release/keys/release.pub)"
check "install.sh fetches the channel head or a version's manifest" grep -qF 'manifest_url="${channel_url}$channel/manifest.json"' deploy/install.sh
check "install.sh verifies the manifest signature with openssl over the raw payload" grep -qF 'openssl pkeyutl -verify -pubin -inkey "$work/key.pem" -rawin -in "$work/payload" -sigfile "$work/signature"' deploy/install.sh
check "install.sh verifies the signature before anything is unpacked" test "$(grep -nE 'verifying the Ed25519 signature of the release manifest' deploy/install.sh | cut -d: -f1)" -lt "$(grep -nF 'unpack "$tmp/$name" "$name"' deploy/install.sh | cut -d: -f1)"
check "install.sh unpacks nothing when the signature fails" grep -qF 'is not signed by the release key; nothing was unpacked' deploy/install.sh
check "install.sh checks the archive against the sha256 of the verified manifest" grep -qF 'printf '"'"'%s  %s\n'"'"' "$sha256" "$name" | sha256sum -c --strict --quiet' deploy/install.sh
check "install.sh keeps the signed manifest beside the installed version" grep -qF 'install -m 0644 -o root -g root "$tmp/manifest.json" "$OPT/staging/manifest.json"' deploy/install.sh
check "install.sh allots the uid range before the policy is written" test "$(grep -nE '^  allot_uid_range$' deploy/install.sh | cut -d: -f1)" -lt "$(grep -nE '^  install_policy$' deploy/install.sh | cut -d: -f1)"
check "install.sh writes the uid range under uid_range of the agent policy" grep -qF 'uid_range: { from: $uid_from, to: $uid_to }' deploy/install.sh
check "install.sh installs the agent policy from the release" grep -qF 'release_file deploy/agent.yaml "$here/agent.yaml"' deploy/install.sh
check "install.sh keeps an existing agent policy" grep -qF 'exists from an earlier installation; kept as it is' deploy/install.sh
check "deploy/agent.yaml carries one uid_range line under policy" test "$(grep -cE '^  uid_range: \{ from: [0-9]+, to: [0-9]+ \}$' deploy/agent.yaml)" = "1"
check "deploy/agent.yaml starts with the policy key" test "$(head -n 1 deploy/agent.yaml)" = "policy:"
check "deploy/agent.yaml names the check of the zones on named" grep -qF 'named.check: ["named-checkconf", "-z"]' deploy/agent.yaml
check "host-vm.sh expects that check in the installed policy" grep -qF 'named.check' hack/host-vm.sh
check "deploy/agent.yaml names the check of the server blocks on nginx" grep -qF 'nginx.test: ["nginx", "-t"]' deploy/agent.yaml
check "deploy/agent.yaml carries the certificate and challenge roots of the panel" grep -qF 'certs: /etc/ssl/keel, acme: /var/lib/keel-panel-acme' deploy/agent.yaml
check "deploy/agent.yaml carries the database dump root of the panel" grep -qF 'dumps: /var/lib/keel-panel-dumps' deploy/agent.yaml
check "deploy/agent.yaml lets mariadb.exec run the mariadb client and dump" grep -qF '{ mariadb: [mariadb, --batch, --sandbox, --skip-column-names] }, { mariadb-dump: [mariadb-dump, ' deploy/agent.yaml
check "deploy/agent.yaml carries the passwd-file and maildir roots of the panel" grep -qF 'mail: /etc/postfix/keel, dovecot: /etc/dovecot/keel, maildirs: /var/lib/keel-panel-mail' deploy/agent.yaml
check "deploy/agent.yaml names the checks of postfix and dovecot" grep -qF 'postfix.check: ["postfix", "check"], dovecot.check: ["doveconf", "-n"]' deploy/agent.yaml
check "deploy/agent.yaml lets postmap build the three virtual maps" grep -qF '{ postmap: [postmap, "hash:/etc/postfix/keel/keel-panel-domains", "hash:/etc/postfix/keel/keel-panel-mailboxes", "hash:/etc/postfix/keel/keel-panel-aliases"] }' deploy/agent.yaml
check "deploy/agent.yaml lets the maildirs be archived to standard output" grep -qF '{ mail.archive: [tar, --create, --file=-, --directory=/var/lib/keel-panel-mail, .] }' deploy/agent.yaml
check "deploy/agent.yaml carries the user file and the per-account files of vsftpd" grep -qF 'ftp: /etc/vsftpd/keel, ftp-users: /etc/vsftpd/keel-users' deploy/agent.yaml
check "deploy/agent.yaml carries the transfer root the file manager stages uploads and downloads in" grep -qF 'transfer: /var/lib/keel-panel-transfer' deploy/agent.yaml
check "deploy/agent.yaml names the check of vsftpd" grep -qF 'vsftpd.check: ["vsftpd", "/etc/vsftpd.conf", "-v"]' deploy/agent.yaml
check "deploy/agent.yaml names the accounts of the panel bare, lets www-data search their homes and names the per-account files of vsftpd after them" grep -qF 'panel: { user_prefix: hp_, names: bare, home_roots: [www], home_group: www-data, account_roots: [ftp-users], classes: { mail_signing: {}, backup: { archives: backups, homes: www, maildirs: maildirs, dumps: dumps }, schedule: { memory_mb: 512, tasks: 64, run_minutes: 360, account_memory_mb: 1024, account_tasks: 100 } }, drop_in_prefix: keel-panel- }' deploy/agent.yaml
check "deploy/agent.yaml carries the archive root of the site backups" grep -qF 'backups: /var/lib/keel-panel-backups }' deploy/agent.yaml
check "deploy/agent.yaml carries no plugins section while the release carries no plugin host" bash -c '! grep -q "^[[:space:]]*plugins:" deploy/agent.yaml'
for version in 8.2 8.3 8.4; do
  check "deploy/agent.yaml carries the pool root of php$version-fpm" grep -qF "pools-$version: /etc/php/$version/fpm/pool.d" deploy/agent.yaml
  check "deploy/agent.yaml names the check of php$version-fpm" grep -qF "php$version-fpm.test: [\"php-fpm$version\", \"-t\"]" deploy/agent.yaml
done
for product in bill dns panel vm; do
  check "deploy/agent.yaml carries the section of $product" grep -qE "^    $product: \{ .*drop_in_prefix: keel-$product- \}$" deploy/agent.yaml
done
check "install.sh waits for the readiness notification of keel.service" grep -qF 'did not report READY=1 to the service manager' deploy/install.sh
check "install.sh reads the setup key from the journal" grep -qF "grep -oE '/setup\?key=kok_[0-9a-f]{64}'" deploy/install.sh
check "install.sh prints the setup link" grep -qF 'say "  setup link:   https://$host:$port/setup?key=$key"' deploy/install.sh
check "install.sh creates no administrator over the socket" test "$(grep -cE 'keel\.principal\.create|auth\.password\.set|--admin' deploy/install.sh)" = "0"
check "install.sh calls only settings.get and settings.set over the socket" test "$(grep -oE 'run_keel ctl [^ ]+' deploy/install.sh | sort -u)" = "$(printf 'run_keel ctl settings.get\nrun_keel ctl settings.set')"
check "install.sh sets the update channel after the service is ready and before the report" test "$(grep -nE '^  start_service$' deploy/install.sh | cut -d: -f1)" -lt "$(grep -nE '^  set_updates_channel$' deploy/install.sh | cut -d: -f1)" -a "$(grep -nE '^  set_updates_channel$' deploy/install.sh | cut -d: -f1)" -lt "$(grep -nE '^  report$' deploy/install.sh | cut -d: -f1)"
updates_from() {
  local stored=$1 release=$2
  shift 2
  bash -c '
set -Eeuo pipefail
source deploy/install.sh
trap on_error ERR
setting=$1
version=$2
shift 2
parse_args --product demo "$@"
run_keel() {
  case "$*" in
    "ctl settings.get key=update.channel --out table")
      if [ "$setting" = refused ]; then return 1; fi
      printf "key     update.channel\nvalue   %s\nscope   %s\n" "${setting:-stable}" "${setting:+00000000000000000000000000}"
      ;;
    "ctl settings.set key=update.channel value="*) setting=${4#value=} ;;
    *) return 1 ;;
  esac
}
set_updates_channel >/dev/null
printf "%s %s\n" "${setting:-stable}" "${updates_missed:-$updates_channel}"
' bash "$stored" "$release" "$@" 2>/dev/null
}
check "after --channel beta the setting update.channel is beta" test "$(updates_from '' 0.8.0-rc.1 --channel beta)" = "beta beta"
check "without a channel the setting update.channel stays stable" test "$(updates_from '' 0.6.2)" = "stable stable"
check "a pre-release from --binary sets update.channel to beta" test "$(updates_from '' 0.8.0-rc.1 --binary /tmp/keel)" = "beta beta"
check "a pre-release from --version sets update.channel to beta" test "$(updates_from '' 0.8.0-rc.1 --version 0.8.0-rc.1)" = "beta beta"
check "--channel stable stands over a pre-release from --binary" test "$(updates_from '' 0.8.0-rc.1 --binary /tmp/keel --channel stable)" = "stable stable"
check "a stored update.channel is kept and named" test "$(updates_from stable 0.8.0-rc.1 --channel beta)" = "stable stable"
check "an unreachable setting asks for nothing when the channel is stable" test "$(updates_from refused 0.6.2)" = "refused stable"
check "an unreachable setting does not stop install.sh" test "$(updates_from refused 0.8.0-rc.1 --channel beta)" = "refused beta"
check "uninstall.sh removes the agent and control sockets" grep -qF 'SOCKETS=("$RUN/agent.sock" "$RUN/core.sock")' deploy/uninstall.sh
check "uninstall.sh removes the key of the agent, the records and the credentials of the jobs with the data" grep -qF 'for path in "$ETC" "$RUN" "$SOFTWARE" "$SCHEDULE" "$AGENT" "$AGENT_RUN" "$GUARD_LIB" "${TASK_LOGS[@]}"; do' deploy/uninstall.sh
uninstall_line() {
  grep -nFm1 "$1" deploy/uninstall.sh | cut -d: -f1
}
check "uninstall.sh ends the jobs after the agent and before it removes the step that records their end" test "$(uninstall_line 'systemctl stop "$unit"')" -lt "$(uninstall_line 'systemctl stop "$JOBS"')" -a "$(uninstall_line 'systemctl stop "$JOBS"')" -lt "$(uninstall_line 'rm -rf "$JOBS_DROP_IN_DIR"')"
check "uninstall.sh reloads systemd after the drop-in of the jobs is gone" test "$(uninstall_line 'rm -rf "$JOBS_DROP_IN_DIR"')" -lt "$(uninstall_line 'systemctl daemon-reload')"
check "the deploy README names the channel flags" grep -qE -- '--channel-url' deploy/README.md
check "the deploy README names the setup link" grep -qF 'setup link' deploy/README.md
check "install.sh waits for /readyz with the generated certificate" grep -qE 'curl .*--cacert "\$CERT" "https://\$host:\$port/readyz"' deploy/install.sh
check "install.sh names the certificate under the data directory" grep -qE '^CERT=\$LIB/tls/cert\.pem$' deploy/install.sh
check "install.sh prints the https address" grep -qE 'say "  URL:          https://\$host:\$port/"' deploy/install.sh
check "install.sh prints the certificate fingerprint" grep -qE 'SHA-256 \$fingerprint' deploy/install.sh
check "install.sh shows the API example over https" grep -qE "curl -sS --cacert \\\$CERT -X POST https://" deploy/install.sh
check "install.sh names the certificate's subjects when listen is unspecified" grep -qE 'names:.*\$name, localhost, 127\.0\.0\.1 and ::1' deploy/install.sh
check "install.sh pins the API example to a certificate name when listen is unspecified" grep -qE 'curl -sS --cacert \$CERT --resolve \\"\$name:\$port:\$host\\" -X POST https://\$name:\$port/' deploy/install.sh
check "install.sh prints no plain address" test "$(grep -cE 'http://\$host' deploy/install.sh)" = "0"
refuses_plain_http() {
  local out
  if out=$(bash deploy/install.sh --product demo --channel-url http://127.0.0.1:9/ </dev/null 2>&1); then
    return 1
  fi
  grep -qF 'is plain http; a release channel is read over https' <<<"$out" && grep -qF -- '--insecure-rehearsal-channel' <<<"$out"
}

admits_rehearsal_http() {
  local out
  out=$(bash deploy/install.sh --product demo --channel-url http://127.0.0.1:9/ --insecure-rehearsal-channel </dev/null 2>&1 || true)
  grep -qF 'warning: the channel http://127.0.0.1:9/ is reached over plain http' <<<"$out" && ! grep -qF 'is plain http; a release channel' <<<"$out"
}

check "install.sh refuses a plain http channel without --insecure-rehearsal-channel" refuses_plain_http
check "install.sh admits a plain http channel with --insecure-rehearsal-channel and warns" admits_rehearsal_http
rendered_config() {
  bash -c 'set -Eeuo pipefail; source deploy/install.sh; listen=$KERNEL_LISTEN; channel_url=$1; insecure_rehearsal_channel=$2; render_config' bash "$@"
}

rendered_listen() {
  bash -c 'set -Eeuo pipefail; source deploy/install.sh; parse_args --product demo "$@"; render_config' bash "$@"
}

refuses_odd_rehearsal_url() {
  local out
  if out=$(bash deploy/install.sh --product demo --channel-url "$1" --insecure-rehearsal-channel </dev/null 2>&1); then
    return 1
  fi
  grep -qF 'carries a character that is not written into' <<<"$out"
}

check "install.sh writes the channel and the rehearsal setting into config.yaml for a plain http channel named a rehearsal" test "$(rendered_config http://127.0.0.1:8098/ 1)" = "$(printf 'update:\n  channel_url: "http://127.0.0.1:8098/"\n  insecure_rehearsal_channel: true')"
check "install.sh writes nothing about the rehearsal for an https channel even with the flag" test -z "$(rendered_config https://dl.example.org/keel/ 1)"
check "install.sh writes nothing about the rehearsal without the flag" test -z "$(rendered_config https://dl.globalart.hu/keel/ 0)"
check "install.sh refuses a rehearsal channel address with a double quote" refuses_odd_rehearsal_url 'http://a"b/'
check "install.sh refuses a rehearsal channel address with a backslash" refuses_odd_rehearsal_url 'http://a\b/'
check "install.sh refuses a rehearsal channel address with a single quote" refuses_odd_rehearsal_url "http://a'b/"
check "install.sh refuses a rehearsal channel address with a space" refuses_odd_rehearsal_url 'http://a b/'
check "install.sh refuses a rehearsal channel address with a dollar sign" refuses_odd_rehearsal_url 'http://a$b/'
check "install.sh listens on every address without --listen" test "$(rendered_listen)" = 'listen: "0.0.0.0:1500"'
check "install.sh writes no listen for the kernel's default" test -z "$(rendered_listen --listen 127.0.0.1:1500)"
check "the deploy README names the rehearsal flag and the setting" test "$(grep -cF -e '--insecure-rehearsal-channel' -e 'insecure_rehearsal_channel' deploy/README.md)" -ge 2
check "install-vm.sh names its plain http channel as a rehearsal" grep -qF -- '--channel-url "http://127.0.0.1:$CHANNEL_PORT/" --insecure-rehearsal-channel' hack/install-vm.sh
check "update-vm.sh names its plain http channel as a rehearsal for the kernel and the root side" test "$(grep -cF -e 'insecure_rehearsal_channel: true' -e '--insecure-rehearsal-channel --release-key' hack/update-vm.sh)" = "2"
check "update-vm.sh signs the head of its rehearsal channel with an expiry" grep -qF -- '--expires-at' hack/update-vm.sh

unit_value() {
  local unit=$1 key=$2
  sed -nE "s|^$key=(.*)$|\1|p" "deploy/systemd/$unit"
}

for unit in "${units[@]}"; do
  check "deploy/systemd/$unit exists" test -f "deploy/systemd/$unit"
  check "install.sh installs $unit" grep -qE "^UNITS=\(.*\b$unit\b" deploy/install.sh
  check "uninstall.sh removes $unit" grep -qE "^UNITS=\(.*\b$unit\b" deploy/uninstall.sh
  check "$unit has a [Unit] section" grep -qxF "[Unit]" "deploy/systemd/$unit"
done
for unit in "${enabled_units[@]}"; do
  check "install.sh enables $unit" grep -qE "^ENABLED_UNITS=\(.*\b$unit\b" deploy/install.sh
  check "$unit carries an install section" grep -qxF "WantedBy=multi-user.target" "deploy/systemd/$unit"
done
check "install.sh installs the link of a node from the release" grep -qF 'install -m 0644 -o root -g root "$OPT/versions/$version/deploy/systemd/$LINK_UNIT" "$UNIT_DIR/$LINK_UNIT"' deploy/install.sh
check "install.sh names the unit of the link" grep -qxF 'LINK_UNIT=keel-link.service' deploy/install.sh
check "install.sh neither enables nor starts the link of a node" test -z "$(grep -E 'systemctl .*(LINK_UNIT|keel-link)|^ENABLED_UNITS=.*keel-link' deploy/install.sh)"
check "uninstall.sh removes the link of a node" grep -qE '^UNITS=\(.*\bkeel-link\.service\b' deploy/uninstall.sh
check "uninstall.sh removes the unit of the guests" grep -qE '^UNITS=\(.*\bkeel-vm-guests\.service\b' deploy/uninstall.sh
check "uninstall.sh names the drop-in of the guests the setup writes" grep -qxF "const DROP_IN: &str = \"/etc/systemd/system/keel-vm-guests.service.d/$(sed -nE 's|^GUESTS_DROP_IN=\$GUESTS_DROP_IN_DIR/||p' deploy/uninstall.sh)\";" products/vm/src/setup.rs
check "keel-vm-guests.service asks the guests when it stops and has more time than they do" test "$(unit_value keel-vm-guests.service ExecStop) $(unit_value keel-vm-guests.service TimeoutStopSec)" = "/opt/keel/bin/current vm shutdown 210"
check "keel-vm-guests.service stops before the panel, the agent and the link of a node" grep -qxF 'After=keel.service keel-link.service keel-privileged.service' deploy/systemd/keel-vm-guests.service
check "install.sh enables the listed units" grep -qF 'systemctl enable "${ENABLED_UNITS[@]}"' deploy/install.sh
check "install.sh installs every listed unit into the unit directory" grep -qF 'install -m 0644 -o root -g root "$OPT/versions/$version/deploy/systemd/$unit" "$UNIT_DIR/$unit"' deploy/install.sh
check "install.sh starts the privileged unit and the update trigger" grep -qF 'systemctl start keel-privileged.service keel-update.path' deploy/install.sh
check "keel-update.service is started by the path unit alone" test -z "$(unit_value keel-update.service WantedBy)"
check "keel.service runs as keel" test "$(unit_value keel.service User)" = "keel"
check "keel.service is Type=notify" test "$(unit_value keel.service Type)" = "notify"
check "keel.service is watched every 60 s" test "$(unit_value keel.service WatchdogSec)" = "60"
check "keel.service takes notifications from the main process" test "$(unit_value keel.service NotifyAccess)" = "main"
check "keel-containers.service and keel-link.service alone of the other units are Type=notify" test "$(grep -l '^Type=notify$' deploy/systemd/keel-*.service | tr '\n' ' ')" = "deploy/systemd/keel-containers.service deploy/systemd/keel-link.service "
check "keel-containers.service sets the port rules before an engine and the agent start" test "$(unit_value keel-containers.service Before)" = "docker.service keel-podman.service keel-privileged.service podman-restart.service"
check "uninstall.sh removes the units of the containers" grep -qxF 'CONTAINER_UNITS=(keel-containers.service keel-podman.service keel-containers.slice)' deploy/uninstall.sh
check "uninstall.sh stops the containers before it removes their port rules" test "$(grep -n 'stop_containers_of "\$engine"' deploy/uninstall.sh | cut -d: -f1)" -lt "$(grep -n 'nft delete table inet "\$CONTAINER_TABLE"' deploy/uninstall.sh | cut -d: -f1)"
check "uninstall.sh stops the parent slice only when no container may still run" test "$(grep -A1 -xF '  if ! containers_still_run; then' deploy/uninstall.sh | sed -n 2p)" = '    stop_unit "$CONTAINER_PARENT_SLICE"'
check "keel-guard.service loads the ready rules with nft itself, whatever keel is installed" test "$(unit_value keel-guard.service ExecStart)" = "/usr/sbin/nft -f /var/lib/keel-guard/current/rules.nft"
check "keel-guard.service loads them once and stays" test "$(unit_value keel-guard.service Type) $(unit_value keel-guard.service RemainAfterExit)" = "oneshot yes"
check "keel-guard.service comes before the network and after what flushes the ruleset" test "$(unit_value keel-guard.service Before) $(unit_value keel-guard.service Wants) $(unit_value keel-guard.service After)" = "network-pre.target shutdown.target network-pre.target nftables.service"
check "keel-guard.service waits for no other default dependency and is skipped without rules" test "$(unit_value keel-guard.service DefaultDependencies) $(unit_value keel-guard.service ConditionPathExists)" = "no /var/lib/keel-guard/current/rules.nft"
check "keel-guard.service opens nothing when it stops" test -z "$(grep -E '^Exec(Stop|StopPost|Reload)=' deploy/systemd/keel-guard.service)"
check "neither install.sh nor its lists enable the firewall" test "$(grep -c 'keel-guard' deploy/install.sh)" = "0"
check "keel-podman.service leaves the containers running when it stops" test "$(unit_value keel-podman.service KillMode)" = "process"
check "keel-podman.service reads no registry password of root" test "$(unit_value keel-podman.service Environment)" = "REGISTRY_AUTH_FILE=/run/keel-containers/empty-auth.json"
check "keel.service restarts on the kernel's restart exit status" test "$(unit_value keel.service RestartForceExitStatus)" = "75"
check "keel.service counts the restart exit status as a clean exit" test "$(unit_value keel.service SuccessExitStatus)" = "75"
check "keel-privileged.service runs as root" test "$(unit_value keel-privileged.service User)" = "root"
check "keel-update.service runs as root" test "$(unit_value keel-update.service User)" = "root"
check "keel-update.service is a oneshot" test "$(unit_value keel-update.service Type)" = "oneshot"
check "keel-update.path watches the update request" test "$(unit_value keel-update.path PathExists)" = "/var/lib/keel/update.request"
check "keel-update.path starts keel-update.service" test "$(unit_value keel-update.path Unit)" = "keel-update.service"
check "keel-privileged.service runs privileged with the socket and the policy" test "$(unit_value keel-privileged.service ExecStart)" = "/opt/keel/bin/current privileged --socket /run/keel/agent.sock --policy /etc/keel/agent.yaml"
check "keel-update.service runs the update from the request" test "$(unit_value keel-update.service ExecStart)" = "/opt/keel/bin/current privileged update --from-request"
check "keel.service alone owns the runtime directory" test "$(grep -l '^RuntimeDirectory=keel$' deploy/systemd/* | tr '\n' ' ')" = "deploy/systemd/keel.service "
check "keel.service keeps the runtime directory and the agent socket across its restarts" test "$(unit_value keel.service RuntimeDirectoryPreserve)" = "restart"
check "host-vm.sh --help prints the usage and exits 0" prints_usage hack/host-vm.sh
check "host-vm.sh proves the refusal outside file_roots in the journal" grep -qF 'check "the refusal is in the journal with its request id"' hack/host-vm.sh
check "host-vm.sh proves the rollback of a broken template without downtime" grep -qF 'check "$NAMED_UNIT was not restarted"' hack/host-vm.sh
check "host-vm.sh proves the user inside the uid range" grep -qF 'check "the uid $uid is inside the uid range of the policy"' hack/host-vm.sh
check "keel.service, keel-link.service, keel-mail-filter.service and keel-webmail.service alone drop privileges with NoNewPrivileges" test "$(grep -l '^NoNewPrivileges=yes$' deploy/systemd/* | tr '\n' ' ')" = "deploy/systemd/keel-link.service deploy/systemd/keel-mail-filter.service deploy/systemd/keel-webmail.service deploy/systemd/keel.service "
check "the kernel unit, the link of a node, the mail filter and the mail client are the only ones that are not root" test "$(grep -L '^User=root$' deploy/systemd/*.service | tr '\n' ' ')" = "deploy/systemd/keel-link.service deploy/systemd/keel-mail-filter.service deploy/systemd/keel-webmail.service deploy/systemd/keel.service "
check "keel-mail-filter.service runs as a user of its own" test "$(unit_value keel-mail-filter.service User)" = "keel-mail-filter"
check "keel-mail-filter.service reaches no network" test "$(unit_value keel-mail-filter.service PrivateNetwork)" = "yes"
check "keel-webmail.service runs as a user of its own" test "$(unit_value keel-webmail.service User)" = "keel-webmail"
check "keel-webmail.service reaches no network" test "$(unit_value keel-webmail.service PrivateNetwork) $(unit_value keel-webmail.service RestrictAddressFamilies)" = "yes AF_UNIX"
check "keel-webmail.service stays off until the mail is set up" test "$(unit_value keel-webmail.service ConditionPathExists)" = "/etc/keel-webmail/config.yaml"
check "keel-webmail.service outlives a letter that takes its memory" test "$(unit_value keel-webmail.service MemoryMax) $(unit_value keel-webmail.service OOMPolicy)" = "256M continue"
check "keel-webmail.service sees neither the secrets of keel nor the mailboxes nor the sites" test "$(unit_value keel-webmail.service InaccessiblePaths | tr '\n' ' ')" = "-/etc/keel -/run/keel -/run/postgresql -/var/lib/keel -/var/lib/keel-panel-mail -/var/lib/keel-panel-dkim -/var/www "
check "a release that does not know the mail client is not asked for it over and over" test "$(unit_value keel-webmail.service RestartPreventExitStatus)" = 2
check "keel-link.service runs as keel" test "$(unit_value keel-link.service User)" = "keel"
check "keel-link.service gets a copy of node.yaml from systemd" test "$(unit_value keel-link.service LoadCredential)" = "node.yaml:/etc/keel/node.yaml"
check "keel-link.service keeps its keys in a directory of its own" test "$(unit_value keel-link.service StateDirectory) $(unit_value keel-link.service StateDirectoryMode)" = "keel-link 0700"
check "systemd never gives up on the agent and on the link of a node" test "$(unit_value keel-privileged.service StartLimitIntervalSec) $(unit_value keel-link.service StartLimitIntervalSec)" = "0 0"
check "update-vm.sh --help prints the usage and exits 0" prints_usage hack/update-vm.sh
check "backup-vm.sh --help prints the usage and exits 0" prints_usage hack/backup-vm.sh
check "install-vm.sh --help prints the usage and exits 0" prints_usage hack/install-vm.sh
check "dns-vm.sh --help prints the usage and exits 0" prints_usage hack/dns-vm.sh
check "dns-vm.sh installs through install.sh with dns from a local archive" grep -qF 'bash deploy/install.sh --product dns --listen 127.0.0.1:1500 --binary "$archive" --yes' hack/dns-vm.sh
check "dns-vm.sh asks named for the zones with dig" grep -qF 'check "named answers $CLI_ZONE authoritatively" served "$CLI_ZONE"' hack/dns-vm.sh
check "dns-vm.sh proves the rollback of a broken template without downtime" grep -qF 'check "named answered every poll during the broken apply"' hack/dns-vm.sh
check "panel-vm.sh --help prints the usage and exits 0" prints_usage hack/panel-vm.sh
check "panel-vm.sh installs through install.sh with panel from a local archive" grep -qF 'bash deploy/install.sh --product panel --listen 127.0.0.1:1500 --binary "$archive" --yes' hack/panel-vm.sh
check "panel-vm.sh proves the lock of a suspended account" grep -qF 'check "the operating-system account is locked and expired while its account is suspended"' hack/panel-vm.sh
check "panel-vm.sh proves the removal with the account" grep -qF 'check "$USER_NAME and its home are gone"' hack/panel-vm.sh
check "panel-vm.sh proves nginx serving an issued certificate" grep -qF 'check "nginx serves the issued certificate"' hack/panel-vm.sh
check "panel-vm.sh proves a database user reaching its database" grep -qF 'check "$DATABASE_USER creates a table in $DATABASE with its password"' hack/panel-vm.sh
check "panel-vm.sh proves an FTP session chrooted to its site" grep -qF 'check "/ of the session is $FTP_CHROOT with nothing of the host above it"' hack/panel-vm.sh
check "panel-vm.sh proves a site restored from its backup" grep -qF 'check "the index of the site is back after the restore, owned by $USER_NAME"' hack/panel-vm.sh
check "panel-vm.sh proves an archive changed by keel is not restored" grep -qF 'check "the restore of an archive keel changed fails"' hack/panel-vm.sh
check "panel-vm.sh proves the mariadb client of the agent runs sandboxed" grep -qF 'check "the mariadb client refuses a shell escape under --sandbox"' hack/panel-vm.sh
check "panel-vm.sh leaves the packages of panel to install.sh" test "$(grep -cE 'apt-get install .*\b(nginx|php-fpm|mariadb-server|postfix|dovecot-core|vsftpd)\b' hack/panel-vm.sh)" = "0"
check "panel-vm.sh finds every package of panel installed" grep -qF 'check "the package $package is installed" package_installed "$package"' hack/panel-vm.sh
check "panel-vm.sh finds every unit of panel running" grep -qF 'check "$unit is enabled and running" unit_running "$unit"' hack/panel-vm.sh
check "panel-vm.sh takes the Let's Encrypt staging directory unless --production is given" grep -qF 'ACME_DIRECTORY=$PRODUCTION' hack/panel-vm.sh
check "panel-vm.sh names --production in its usage" grep -qE '^       hack/panel-vm.sh ssl <domain> \[--production\]$' hack/panel-vm.sh
check "peers-vm.sh --help prints the usage and exits 0" prints_usage hack/peers-vm.sh
check "peers-vm.sh installs through install.sh listening on the address the other machine reaches" grep -qF 'bash deploy/install.sh --product "$product" --listen "$address:$PORT" --binary "$archive" --yes' hack/peers-vm.sh
check "peers-vm.sh trusts the neighbour's certificate through the trust store of the system" grep -qF 'update-ca-certificates' hack/peers-vm.sh
check "peers-vm.sh pairs by code over the CLI" grep -qF 'call peer.create "url=\"$url\"" "code=\"$code\""' hack/peers-vm.sh
check "peers-vm.sh lets the dns machine deliver its events to the address of the panel machine" grep -qF 'called settings.set key=webhook.private_targets value=true' hack/peers-vm.sh
check "peers-vm.sh proves a site's zone in the account of its customer on the other machine" grep -qF 'check "the zone belongs to the account of the customer the panel machine named by its origin"' hack/peers-vm.sh
check "peers-vm.sh proves the repeat of a signed event received once" grep -qF 'check "the event of the zone is still once in the inbox and on the bus after its repeat"' hack/peers-vm.sh
check "peers-vm.sh proves one service for two opens with one key" grep -qF 'check "the dns machine holds one service of that external id, in the customer'"'"'s account"' hack/peers-vm.sh
check "peers-vm.sh proves a revoked token answering 401" grep -qF 'check "the revoked API token answers 401"' hack/peers-vm.sh
check "peers-vm.sh makes the archive path absolute before it changes into the checkout" test "$(grep -nF 'archive=$(realpath -- "$archive")' hack/peers-vm.sh | cut -d: -f1)" -lt "$(grep -nF 'cd "$(dirname "$0")/.."' hack/peers-vm.sh | cut -d: -f1)"
check "peers-vm.sh finds svc.service.opened delivered to the panel machine before it deletes the link" test "$(grep -nF 'check "svc.service.opened of the service went to the hook of the panel machine and was delivered before the link goes"' hack/peers-vm.sh | cut -d: -f1)" -lt "$(grep -nF 'called peer.delete' hack/peers-vm.sh | cut -d: -f1)"
check "install.sh prepares the products after the policy and before the units" test "$(grep -nE '^  install_policy$' deploy/install.sh | cut -d: -f1)" -lt "$(grep -nE '^  prepare_products$' deploy/install.sh | cut -d: -f1)" -a "$(grep -nE '^  prepare_products$' deploy/install.sh | cut -d: -f1)" -lt "$(grep -nE '^  install_units$' deploy/install.sh | cut -d: -f1)"
check "install.sh installs the packages of panel through the package manager" grep -qF '  apt_install "${packages[@]}"' deploy/install.sh
for root in /var/www /etc/ssl/keel /var/lib/keel-panel-acme /var/lib/keel-panel-dumps /var/lib/keel-panel-backups /var/lib/keel-panel-transfer /etc/postfix/keel /etc/dovecot/keel /var/lib/keel-panel-mail /etc/vsftpd/keel /etc/vsftpd/keel-users; do
  check "install.sh prepares the root $root the policy names" test "$(grep -cF -- ": $root" deploy/agent.yaml)" -ge 1 -a "$(grep -cE "^PANEL_[A-Z_]+=$root$" deploy/install.sh)" = "1"
done
check "install.sh checks vsftpd.conf the way vsftpd.check of the policy does" grep -qF 'PANEL_FTP_CONF=/etc/vsftpd.conf' deploy/install.sh
check "install.sh names the passwd-file the panel writes into the dovecot root" grep -qF 'PANEL_MAIL_PASSWD=$PANEL_MAIL_PASSWD_DIR/keel-panel-passwd' deploy/install.sh
check "install-vm.sh runs the installer through curl and bash from the served channel" grep -qF 'curl -fsSL "http://127.0.0.1:$CHANNEL_PORT/install.sh" | bash -s -- --product "$product" --channel-url "http://127.0.0.1:$CHANNEL_PORT/"' hack/install-vm.sh
check "install-vm.sh checks that root runs keel privileged alone" grep -qF 'check "root runs keel privileged and nothing else of keel"' hack/install-vm.sh
check "install-vm.sh follows the setup link" grep -qF 'check "keel.setup.admin with the key creates the first administrator"' hack/install-vm.sh
for flag in --with-secret-key --out; do
  check "backup-vm.sh exercises keel backup $flag" grep -qE -- "backup .*$flag" hack/backup-vm.sh
done
check "backup-vm.sh exercises keel restore --with-secret-key" grep -qE -- 'restore "\$staged" --with-secret-key' hack/backup-vm.sh

if [ -z "$keel" ]; then
  cargo build -p keel-bin
  keel="${CARGO_TARGET_DIR:-target}/debug/keel"
fi
if [ ! -x "$keel" ]; then
  echo "$keel is not an executable binary" >&2
  exit 2
fi

help=$("$keel" --help)
product_help=$("$keel" product --help)
ctl_help=$("$keel" ctl --help)
update_help=$("$keel" update --help)

check "the subcommand update is in keel --help" lists_subcommand "$help" update
for subcommand in backup restore; do
  check "the subcommand $subcommand is in keel --help" lists_subcommand "$help" "$subcommand"
  check "the flag --with-secret-key of $subcommand is in keel $subcommand --help" lists_flag "$("$keel" "$subcommand" --help)" --with-secret-key
done
for subcommand in inspect fetch; do
  check "backup $subcommand is in keel backup --help" lists_subcommand "$("$keel" backup --help)" "$subcommand"
done
check "the flag --passphrase-file of restore is in keel restore --help" lists_flag "$("$keel" restore --help)" --passphrase-file
check "the flag --out of backup is in keel backup --help" lists_flag "$("$keel" backup --help)" --out
check "uninstall.sh --keep-backups is documented in its usage" grep -qE '^\s+--keep-backups\s' deploy/uninstall.sh
check "uninstall.sh keeps the backup directory when asked" grep -qF 'if [ "$keep_backups" -eq 1 ] && [ -d "$LIB/backups" ]; then' deploy/uninstall.sh
check "the deploy README names uninstall.sh --keep-backups" grep -qF -- '--purge --keep-backups' deploy/README.md
for step in check apply rollback; do
  check "update $step is in keel update --help" lists_subcommand "$update_help" "$step"
  check "update-vm.sh or the README exercises keel update $step" grep -qE "update $step\b" hack/update-vm.sh deploy/README.md
done
for flag in --wait --out; do
  check "the flag $flag of update apply is in keel update apply --help" lists_flag "$("$keel" update apply --help)" "$flag"
done

for unit in deploy/systemd/*.service; do
  case ${unit##*/} in
    keel-podman.service | keel-guard.service | keel-mail-filter.service | keel-vm-guests.service) continue ;;
  esac
  line=$(sed -nE 's|^ExecStart=/opt/keel/bin/current (.*)$|\1|p' "$unit")
  check "$unit starts a subcommand of the binary" test -n "$line"
  read -r -a words <<<"$line"
  path=()
  for word in "${words[@]}"; do
    case $word in
      --*) break ;;
      *) path+=("$word") ;;
    esac
  done
  parent_help=$help
  for ((index = 0; index < ${#path[@]}; index++)); do
    check "the subcommand ${path[*]:0:index+1} of $unit is in keel --help" lists_subcommand "$parent_help" "${path[index]}"
    parent_help=$("$keel" "${path[@]:0:index+1}" --help)
  done
  for word in "${words[@]}"; do
    case $word in
      --*) check "the flag $word of $unit is in keel ${path[*]} --help" lists_flag "$parent_help" "$word" ;;
    esac
  done
done

takes_vm_flags() { "$keel" vm setup "$@" --help >/dev/null 2>&1; }
refuses_vm_flags() { ! takes_vm_flags "$@"; }
check "keel vm setup takes the flags install.sh hands to it" takes_vm_flags --storage=local=/srv/vm --bridge=br0:untagged:120,200-299
check "keel vm setup refuses a storage by its flag, before the help" refuses_vm_flags --storage=local=/srv/../etc
check "keel vm setup refuses a bridge by its flag, before the help" refuses_vm_flags --bridge=br0:5000

calls=$(grep -oE 'run_keel [a-z]+( [a-z.]+)?' deploy/install.sh | sed 's/^run_keel //' | sort -u) || true
check "install.sh calls the binary" test -n "$calls"
while read -r subcommand argument; do
  check "the subcommand $subcommand is in keel --help" lists_subcommand "$help" "$subcommand"
  case $subcommand in
    product)
      check "product $argument is in keel product --help" lists_subcommand "$product_help" "$argument"
      ;;
    ctl)
      check "the function $argument is defined in the workspace" function_is_defined "$argument"
      ;;
  esac
done <<<"$calls"

ctl_flags=$(grep -ohE '(run_keel|keel) ctl [a-z.]+.*' deploy/install.sh deploy/README.md | grep -oE -- '--[a-z]+' | sort -u) || true
for flag in $ctl_flags; do
  check "the ctl flag $flag is in keel ctl --help" lists_flag "$ctl_help" "$flag"
done

readme_functions=$(grep -oE 'keel ctl [a-z]+\.[a-z.]+' deploy/README.md | awk '{print $3}' | sort -u) || true
for func in $readme_functions; do
  check "the README's function $func is defined in the workspace" function_is_defined "$func"
done

check "the sample config parses" sample_config_parses

find_openssl() {
  local candidate
  for candidate in openssl /opt/homebrew/opt/openssl@3/bin/openssl /usr/local/opt/openssl@3/bin/openssl; do
    if command -v "$candidate" >/dev/null 2>&1; then
      case $("$candidate" version 2>/dev/null) in
        OpenSSL\ 1.1.*|OpenSSL\ 3*|OpenSSL\ [4-9]*) command -v "$candidate"; return 0 ;;
      esac
    fi
  done
  return 1
}

sourced() {
  local ossl=$1
  shift
  PATH="$(dirname "$ossl"):$PATH" bash -c 'set -Eeuo pipefail; source deploy/install.sh; tmp=$(mktemp -d); trap '"'"'rm -rf "$tmp"'"'"' EXIT; "$@"' bash "$@"
}

verifies() {
  local ossl=$1 manifest=$2 key=$3 out=$4
  sourced "$ossl" verify_signed "$manifest" "$(head -n 1 "$key")" "$out" 2>/dev/null
}

refuses() {
  ! verifies "$@"
}

allots() {
  local ossl=$1 subuid=$2 expected=$3
  local got
  got=$(PATH="$(dirname "$ossl"):$PATH" bash -c 'set -Eeuo pipefail; source deploy/install.sh; SUBID_FILES=("$1"); getent() { printf "root:x:0:0::/root:/bin/sh\nheld:x:165536:1::/:/bin/sh\n"; }; allot_uid_range >/dev/null; printf "%s %s\n" "$uid_from" "$uid_to"' bash "$subuid")
  [ "$got" = "$expected" ]
}

tamper() {
  local field=$1 source=$2 target=$3
  sed -E -e "s/^(  \"$field\": \")Z/\\1Y/" -e t -e "s/^(  \"$field\": \")./\\1Z/" "$source" >"$target"
}

differs() {
  local signed=$1
  shift
  local tampered
  for tampered in "$@"; do
    if cmp -s "$signed" "$tampered"; then
      return 1
    fi
  done
}

if ossl=$(find_openssl); then
  echo "the signature check of install.sh is exercised with $ossl"
  rehearsal=$(mktemp -d)
  trap 'rm -rf "$rehearsal"' EXIT
  cargo run -q -p keel-release -- keygen --out "$rehearsal/keys" --comment "install rehearsal" >/dev/null
  cargo run -q -p keel-release -- keygen --out "$rehearsal/other" --comment "another key" >/dev/null
  printf 'archive' >"$rehearsal/archive"
  cargo run -q -p keel-release -- sign --key "$rehearsal/keys/release.key" --version 0.1.0 --archive "$rehearsal/archive" \
    --min-upgrade-from 0.1.0 --contract 1 --notes "install rehearsal" --out "$rehearsal/manifest.json" >/dev/null
  tamper signature "$rehearsal/manifest.json" "$rehearsal/signature-tampered.json"
  tamper payload "$rehearsal/manifest.json" "$rehearsal/payload-tampered.json"
  printf '{"version":"0.1.0"}\n' >"$rehearsal/unsigned.json"
  check "install.sh accepts a manifest signed by the given key and yields its payload" verifies "$ossl" "$rehearsal/manifest.json" "$rehearsal/keys/release.pub" "$rehearsal/payload.json"
  check "the yielded payload names the version and the sha256 of the archive" test "$(sourced "$ossl" json_string "$rehearsal/payload.json" version) $(sourced "$ossl" json_string "$rehearsal/payload.json" sha256)" = "0.1.0 $(python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$rehearsal/archive")"
  check "install.sh refuses the manifest under another key" refuses "$ossl" "$rehearsal/manifest.json" "$rehearsal/other/release.pub" "$rehearsal/refused.json"
  check "install.sh refuses the manifest under the embedded key" refuses "$ossl" "$rehearsal/manifest.json" crates/release/keys/release.pub "$rehearsal/refused.json"
  check "the tampered signature and payload differ from the signed manifest" differs "$rehearsal/manifest.json" "$rehearsal/signature-tampered.json" "$rehearsal/payload-tampered.json"
  check "install.sh refuses a tampered signature" refuses "$ossl" "$rehearsal/signature-tampered.json" "$rehearsal/keys/release.pub" "$rehearsal/refused.json"
  check "install.sh refuses a tampered payload" refuses "$ossl" "$rehearsal/payload-tampered.json" "$rehearsal/keys/release.pub" "$rehearsal/refused.json"
  check "install.sh refuses a manifest that is not a signed envelope" refuses "$ossl" "$rehearsal/unsigned.json" "$rehearsal/keys/release.pub" "$rehearsal/refused.json"
  check "a refused manifest yields no payload" test ! -e "$rehearsal/refused.json"
  now=$(date +%s)
  cargo run -q -p keel-release -- sign --key "$rehearsal/keys/release.key" --version 0.1.0 --archive "$rehearsal/archive" \
    --min-upgrade-from 0.1.0 --contract 1 --notes "install rehearsal" --expires-at $((now + 3600)) --out "$rehearsal/head-fresh.json" >/dev/null
  cargo run -q -p keel-release -- sign --key "$rehearsal/keys/release.key" --version 0.1.0 --archive "$rehearsal/archive" \
    --min-upgrade-from 0.1.0 --contract 1 --notes "install rehearsal" --expires-at 1 --out "$rehearsal/head-expired.json" >/dev/null
  printf '{\n  "version": "0.1.0",\n  "expires_at": "%s"\n}\n' $((now + 3600)) >"$rehearsal/payload-text-expiry.json"
  printf '{\n  "version": "0.1.0",\n  "expires_at": %s.5\n}\n' $((now + 3600)) >"$rehearsal/payload-float-expiry.json"
  for kind in fresh expired version; do
    mkdir -p "$rehearsal/channel-$kind/stable" "$rehearsal/channel-$kind/versions/0.1.0"
    : >"$rehearsal/channel-$kind/versions/0.1.0/keel-0.1.0-x86_64-linux-musl.tar.zst"
  done
  cp "$rehearsal/head-fresh.json" "$rehearsal/channel-fresh/stable/manifest.json"
  cp "$rehearsal/head-expired.json" "$rehearsal/channel-expired/stable/manifest.json"
  cp "$rehearsal/manifest.json" "$rehearsal/channel-version/stable/manifest.json"
  for kind in fresh expired version; do
    cp "$rehearsal/manifest.json" "$rehearsal/channel-$kind/versions/0.1.0/manifest.json"
  done
  mkdir -p "$rehearsal/stub-empty" "$rehearsal/stub-garbage" "$rehearsal/stub-failing"
  printf '#!/bin/sh\nexit 0\n' >"$rehearsal/stub-empty/date"
  printf '#!/bin/sh\necho not-a-number\n' >"$rehearsal/stub-garbage/date"
  printf '#!/bin/sh\nexit 1\n' >"$rehearsal/stub-failing/date"
  chmod +x "$rehearsal/stub-empty/date" "$rehearsal/stub-garbage/date" "$rehearsal/stub-failing/date"
  printf '{\n  "version": "0.1.0",\n  "expires_at": 9999999999999999999\n}\n' >"$rehearsal/payload-huge-expiry.json"
  fetched_from() {
    local kind=$1 requested=${2:-} stubs=${3:-}
    PATH="${stubs:+$stubs:}$(dirname "$ossl"):$PATH" bash -c '
set -Eeuo pipefail
source deploy/install.sh
channel_dir=$1
RELEASE_KEY=$(head -n 1 "$2")
requested_version=$3
channel_url=http://rehearsal.invalid/
channel=stable
tmp=$(mktemp -d)
trap '"'"'rm -rf "$tmp"'"'"' EXIT
download() { cp "$channel_dir/${1#"$channel_url"}" "$2"; }
sha256sum() { cat >/dev/null; }
install() { :; }
unpack() { printf "unpacked\n"; }
fetch_from_channel
' bash "$rehearsal/channel-$kind" "$rehearsal/keys/release.pub" "$requested" 2>&1
  }
  fetch_reaches_unpack() {
    local out
    out=$(fetched_from "$@") && grep -qxF 'unpacked' <<<"$out"
  }
  fetch_refused_with() {
    local pattern=$1 out
    shift
    if out=$(fetched_from "$@"); then
      return 1
    fi
    grep -qE -- "$pattern" <<<"$out" && ! grep -qxF 'unpacked' <<<"$out"
  }
  freshness() {
    sourced "$ossl" check_head_fresh "$1" "$2" stable 2>&1
  }
  is_fresh() {
    freshness "$@" >/dev/null
  }
  refused_with() {
    local pattern=$1 out
    shift
    if out=$(freshness "$@"); then
      return 1
    fi
    grep -qE -- "$pattern" <<<"$out"
  }
  check "install.sh accepts a head signed with an expiry in the future" verifies "$ossl" "$rehearsal/head-fresh.json" "$rehearsal/keys/release.pub" "$rehearsal/payload-fresh.json"
  check "install.sh reads the expires_at of the verified head" test "$(sourced "$ossl" json_number "$rehearsal/payload-fresh.json" expires_at)" = "$((now + 3600))"
  check "install.sh finds no expires_at in the manifest of a version" test -z "$(sourced "$ossl" json_number "$rehearsal/payload.json" expires_at)"
  check "install.sh takes a head that expires after now" is_fresh "$rehearsal/payload-fresh.json" "$now"
  check "install.sh refuses a head that expires at this very second" refused_with 'expired at' "$rehearsal/payload-fresh.json" "$((now + 3600))"
  check "install.sh names the expiry of a head past it and says to try later or use another channel" refused_with 'expired at .*Try again later.*another channel' "$rehearsal/payload-fresh.json" "$((now + 7200))"
  check "install.sh refuses a head without an expires_at" refused_with 'carries no usable expires_at' "$rehearsal/payload.json" "$now"
  check "install.sh refuses an expires_at that is a string" refused_with 'carries no usable expires_at' "$rehearsal/payload-text-expiry.json" "$now"
  check "install.sh refuses an expires_at that is not a whole number" refused_with 'carries no usable expires_at' "$rehearsal/payload-float-expiry.json" "$now"
  check "install.sh refuses an expires_at too large to compare" refused_with 'carries no usable expires_at' "$rehearsal/payload-huge-expiry.json" "$now"
  check "install.sh refuses a head when the clock gives nothing" refused_with 'clock of this host' "$rehearsal/payload-fresh.json" ""
  check "install.sh refuses a head when the clock does not give a number" refused_with 'clock of this host' "$rehearsal/payload-fresh.json" "not-a-number"
  check "install.sh refuses a head when the clock gives a negative number" refused_with 'clock of this host' "$rehearsal/payload-fresh.json" "-5"
  check "install.sh reads a fresh head through to the unpacking" fetch_reaches_unpack fresh
  check "install.sh refuses an expired head before it unpacks anything" fetch_refused_with 'expired at' expired
  check "install.sh refuses the manifest of a version served in the place of the head before it unpacks anything" fetch_refused_with 'carries no usable expires_at' version
  check "install.sh refuses a fresh head when the date command prints nothing" fetch_refused_with 'clock of this host' fresh "" "$rehearsal/stub-empty"
  check "install.sh refuses a fresh head when the date command prints no number" fetch_refused_with 'clock of this host' fresh "" "$rehearsal/stub-garbage"
  check "install.sh refuses a fresh head when the date command fails" fetch_refused_with 'clock of this host' fresh "" "$rehearsal/stub-failing"
  check "install.sh installs a version of the channel although its head is expired" fetch_reaches_unpack expired 0.1.0
  check "install.sh installs a version of the channel although the clock gives no number" fetch_reaches_unpack version 0.1.0 "$rehearsal/stub-garbage"
  printf 'keel:100000:65536\n' >"$rehearsal/subuid"
  check "install.sh skips uid ranges taken by a subordinate range or an account" allots "$ossl" "$rehearsal/subuid" "231072 296607"
  printf '' >"$rehearsal/empty-subuid"
  check "install.sh allots the first range when nothing claims it" allots "$ossl" "$rehearsal/empty-subuid" "100000 165535"
else
  echo "no OpenSSL 1.1.1 or newer on this host; the signature check of install.sh is not exercised here"
fi

dovecot_offered() {
  local candidate=$1 product=$2 calls=$3
  bash -c '
set -Eeuo pipefail
source deploy/install.sh
offered=$1
calls=$3
os_name() { printf "Debian GNU/Linux 12 (bookworm)\n"; }
apt-get() { printf "apt-get %s\n" "$*" >>"$calls"; }
apt-cache() { printf "dovecot-core:\n  Installed: (none)\n  Candidate: %s\n" "$offered"; }
product_ids=("$2")
check_panel_packages
' bash "$candidate" "$product" "$calls" 2>&1
}

refuses_dovecot_23() {
  local out
  if out=$(dovecot_offered 1:2.3.19.1+dfsg1-2 panel /dev/null); then
    return 1
  fi
  grep -qF 'Debian GNU/Linux 12 (bookworm) offers dovecot-core 1:2.3.19.1+dfsg1-2, and KeelPanel needs dovecot 2.4' <<<"$out" && grep -qF 'nothing is installed. KeelDNS alone installs on this system too: --product dns' <<<"$out"
}

takes_dovecot() {
  local calls
  calls=$(mktemp)
  dovecot_offered "$1" panel "$calls" >/dev/null && grep -qxF 'apt-get update -q' "$calls"
  local code=$?
  rm -f "$calls"
  return "$code"
}

refuses_no_candidate() {
  local out
  if out=$(dovecot_offered '(none)' panel /dev/null); then
    return 1
  fi
  grep -qF 'the package dovecot-core is not in the package sources of this host' <<<"$out"
}

refuses_newer_epoch_of_23() {
  local out
  if out=$(dovecot_offered 2:2.3.21 panel /dev/null); then
    return 1
  fi
  grep -qF 'offers dovecot-core 2:2.3.21, and KeelPanel needs dovecot 2.4' <<<"$out"
}

dovecot_unasked() {
  local calls out
  calls=$(mktemp)
  out=$(dovecot_offered 1:2.3.19.1+dfsg1-2 dns "$calls") && [ -z "$out" ] && [ ! -s "$calls" ]
  local code=$?
  rm -f "$calls"
  return "$code"
}

if command -v dpkg >/dev/null 2>&1; then
  check "install.sh --product panel refuses a system that offers dovecot 2.3" refuses_dovecot_23
  check "install.sh --product panel updates the package lists and takes a system that offers dovecot 2.4" takes_dovecot 1:2.4.1+dfsg1-6
  check "install.sh --product panel refuses sources without a candidate of dovecot-core" refuses_no_candidate
  check "install.sh --product panel refuses dovecot 2.3 under another epoch" refuses_newer_epoch_of_23
  check "install.sh --product panel takes dovecot 2.4 under another epoch" takes_dovecot 2:2.4.0
  check "install.sh without panel asks nothing about dovecot" dovecot_unasked
else
  echo "no dpkg on this host; the dovecot check of install.sh is not exercised here"
fi

mail_host() {
  local dir
  dir=$(mktemp -d)
  mkdir -p "$dir/dovecot/conf.d" "$dir/spool" "$dir/home/ada"
  printf '%s\n' 'virtual_mailbox_domains = $virtual_mailbox_maps' 'virtual_mailbox_maps = ' 'virtual_alias_maps = $virtual_maps' 'virtual_transport = virtual' 'virtual_maps = ' >"$dir/main.cf"
  : >"$dir/dovecot/dovecot.conf"
  : >"$dir/spool/ada"
  echo mail >"$dir/spool/daemon"
  echo No >"$dir/modified"
  printf '%s\n' "$dir"
}

check_mail_under() {
  local dir=$1 product=${2:-panel}
  bash -c '
set -Eeuo pipefail
source deploy/install.sh
dir=$1
PANEL_POSTFIX_MAIN=$dir/main.cf
PANEL_DOVECOT_DIR=$dir/dovecot
PANEL_MAIL_SPOOL=$dir/spool
PANEL_MAIL_MAPS=$dir/maps
PANEL_MAIL_DROP_IN=$dir/dovecot/conf.d/90-keel-panel.conf
postconf() { sed -n "s|^$2 = ||p" "$dir/main.cf"; }
if [ -e "$dir/no-postconf" ]; then
  command() {
    if [ "${2:-}" = postconf ]; then return 1; fi
    builtin command "$@"
  }
fi
dpkg-query() { case ${!#} in dovecot-core) printf installed ;; *) return 1 ;; esac; }
ucfq() {
  case $2 in
    */dovecot.conf) printf "%s:dovecot-core:Yes:%s\n" "$2" "$(cat "$dir/modified")" ;;
    *) printf "%s::Yes:\n" "$2" ;;
  esac
}
getent() { printf "%s\n" "daemon:x:999:999::/:/bin/sh" "ada:x:1000:1000::$dir/home/ada:/bin/sh"; }
product_ids=("$2")
check_panel_mail
' bash "$dir" "$product" 2>&1
}

takes_mail_host() {
  local out
  out=$(check_mail_under "$@") && [ -z "$out" ]
}

refuses_mail_host() {
  local dir=$1 out line
  shift
  if out=$(check_mail_under "$dir"); then
    return 1
  fi
  for line in "$@" 'Nothing is installed or changed. Install KeelPanel on a clean server; KeelDNS alone installs on this host too: --product dns'; do
    grep -qxF -- "$line" <<<"$out" || return 1
  done
  [ "$(wc -l <<<"$out" | tr -d ' ')" -eq "$(($# + 2))" ]
}

mail_dir=$(mail_host)
check "install.sh --product panel takes a host with the postfix and dovecot of the distribution" takes_mail_host "$mail_dir"
printf '%s\n' 'virtual_mailbox_domains = example.test' 'virtual_mailbox_maps = ' 'virtual_alias_maps = $virtual_maps' 'virtual_transport = virtual' 'virtual_maps = ' >"$mail_dir/main.cf"
check "install.sh --product panel refuses a postfix with virtual domains of its own" refuses_mail_host "$mail_dir" "  $mail_dir/main.cf: virtual_mailbox_domains is set to \"example.test\""
check "install.sh --product dns takes a postfix with virtual domains of its own" takes_mail_host "$mail_dir" dns
printf '%s\n' '# virtual_maps = hash:/etc/postfix/old' 'relayhost = relay.example.test' 'virtual_transport = virtual' 'virtual_alias_maps=hash:/etc/postfix/virtual' >"$mail_dir/main.cf"
touch "$mail_dir/no-postconf"
check "install.sh --product panel refuses the virtual settings a removed postfix left in main.cf" refuses_mail_host "$mail_dir" "  $mail_dir/main.cf: virtual_alias_maps is set to \"hash:/etc/postfix/virtual\""
rm -rf "$mail_dir"
mail_dir=$(mail_host)
rm "$mail_dir/spool/ada"
mkdir "$mail_dir/spool/ada"
check "install.sh --product panel takes an empty mail directory of an account" takes_mail_host "$mail_dir"
mkdir "$mail_dir/spool/ada/new"
check "install.sh --product panel refuses a mail directory of an account that is not empty" refuses_mail_host "$mail_dir" "  $mail_dir/spool/ada: the account ada has mail there"
rm -rf "$mail_dir"
mail_dir=$(mail_host)
echo Yes >"$mail_dir/modified"
: >"$mail_dir/dovecot/local.conf"
check "install.sh --product panel refuses a changed and an added file of dovecot" refuses_mail_host "$mail_dir" "  $mail_dir/dovecot/dovecot.conf: not the file the distribution installed" "  $mail_dir/dovecot/local.conf: not the file the distribution installed"
rm -rf "$mail_dir"
mail_dir=$(mail_host)
echo mail >"$mail_dir/spool/ada"
mkdir "$mail_dir/home/ada/mail"
check "install.sh --product panel refuses the mail of an account behind dovecot" refuses_mail_host "$mail_dir" "  $mail_dir/spool/ada: the account ada has mail there" "  $mail_dir/home/ada/mail: the account ada has mail folders there"
printf '%s\n' "virtual_mailbox_domains = hash:$mail_dir/maps/keel-panel-domains" "virtual_mailbox_maps = hash:$mail_dir/maps/keel-panel-mailboxes" "virtual_alias_maps = hash:$mail_dir/maps/keel-panel-aliases" 'virtual_transport = lmtp:unix:private/dovecot-lmtp' 'virtual_maps = ' >"$mail_dir/main.cf"
: >"$mail_dir/dovecot/conf.d/90-keel-panel.conf"
check "install.sh --product panel takes the postfix and dovecot it prepared before" takes_mail_host "$mail_dir"
rm -rf "$mail_dir"
check "install.sh looks at the mail of the host while it checks the host" test -n "$(sed -n '/^check_host() {/,/^}/p' deploy/install.sh | grep -x '  check_panel_mail')"

panel_packages=(nginx php-fpm php-curl php-gd php-intl php-mbstring php-mysql php-xml php-zip mariadb-server mariadb-client postfix dovecot-core dovecot-imapd dovecot-lmtpd vsftpd libpam-pwdfile)
panel_units=(nginx.service mariadb.service postfix.service dovecot.service vsftpd.service php8.4-fpm.service)

packages_of() {
  bash -c 'set -Eeuo pipefail; source deploy/install.sh; product_packages "$1"' bash "$1" | tr '\n' ' '
}

prepare_panel_under() {
  local dir=$1 product=${2:-panel}
  bash -c '
set -Eeuo pipefail
source deploy/install.sh
dir=$1
OPT=$dir/opt
calls=$dir/calls
: >"$calls"
export calls
record() { printf "%s\n" "$*" >>"$calls"; }
PANEL_WWW=$dir/www
PANEL_CERTS=$dir/certs
PANEL_CHALLENGES=$dir/acme
PANEL_DUMPS=$dir/dumps
PANEL_BACKUPS=$dir/backups
PANEL_TRANSFER=$dir/transfer
PANEL_UNIT_DROP_IN_DIR=$dir/keel.service.d
PANEL_UNIT_DROP_IN=$PANEL_UNIT_DROP_IN_DIR/keel-panel.conf
PANEL_MAIL_MAPS=$dir/mail
PANEL_MAIL_PASSWD_DIR=$dir/dovecot
PANEL_MAIL_PASSWD=$PANEL_MAIL_PASSWD_DIR/keel-panel-passwd
PANEL_MAILDIRS=$dir/maildirs
PANEL_MAIL_DROP_IN=$dir/90-keel-panel.conf
PANEL_MAIL_OWN_FILTER=$dir/own-filter
PANEL_FTP_CONF=$dir/vsftpd.conf
PANEL_PAM_DIR=$dir/pam.d
PANEL_FTP_DIR=$dir/ftp
PANEL_FTP_PASSWD=$PANEL_FTP_DIR/keel-panel-passwd
PANEL_FTP_USERS=$dir/ftp-users
DNS_ZONES=$dir/zones
DNS_INCLUDE_DIR=$dir/keel
DNS_INDEX=$DNS_INCLUDE_DIR/keel-dns-zones.conf
DNS_NAMED_LOCAL=$dir/named.conf.local
[ -e "$dir/no-named-local" ] || [ -e "$DNS_NAMED_LOCAL" ] || printf "// existing\n" >"$DNS_NAMED_LOCAL"
mkdir -p "$PANEL_PAM_DIR"
printf "listen=NO\n" >"$PANEL_FTP_CONF"
apt_install() { record apt_install "$@"; }
debconf-set-selections() { cat >"$dir/debconf"; }
getent() { return 2; }
useradd() { record useradd "$@"; }
postmap() { record postmap "$@"; }
postconf() { record postconf "$@"; }
postfix() { record postfix "$@"; }
doveconf() { record doveconf "$@"; }
vsftpd() { record vsftpd "$@"; }
systemctl() {
  record systemctl "$@"
  if [ "$1" = list-unit-files ]; then
    printf "php8.4-fpm.service enabled enabled\n"
  fi
  [ "$1" != enable ] || [ ! -e "$dir/systemctl-fails" ] || return 1
}
chmod() { record chmod "$@"; }
chgrp() { record chgrp "$@"; }
named-checkconf() {
  if grep -qxF "$DNS_INCLUDE_LINE" "$DNS_NAMED_LOCAL"; then
    record named-checkconf "$@" include-present
  else
    record named-checkconf "$@" include-missing
  fi
  [ ! -e "$dir/checkconf-fails" ] || { echo "named-checkconf: refused by the harness" >&2; return 1; }
}
install() {
  record install "$@"
  local directories=0
  local -a paths=()
  while [ $# -gt 0 ]; do
    case $1 in
      -d) directories=1; shift ;;
      -m|-o|-g) shift 2 ;;
      *) paths+=("$1"); shift ;;
    esac
  done
  if [ "$directories" -eq 1 ]; then
    mkdir -p "${paths[@]}"
  else
    cp "${paths[0]}" "${paths[1]}"
  fi
}
product_ids=("$2")
prepare_products >/dev/null
echo "$mail_unsigned" >"$dir/mail-unsigned"
echo "$mail_filtered" >"$dir/mail-filtered"
' bash "$dir" "$product"
}

recorded() {
  grep -qxF -- "$2" "$1/calls"
}

recorded_before() {
  local first second
  first=$(grep -nxF -- "$2" "$1/calls" | head -n 1 | cut -d: -f1)
  second=$(grep -nxF -- "$3" "$1/calls" | head -n 1 | cut -d: -f1)
  [ -n "$first" ] && [ -n "$second" ] && [ "$first" -lt "$second" ]
}

prepared=$(mktemp -d)
trap 'rm -rf "$prepared"; [ -z "${rehearsal:-}" ] || rm -rf "$rehearsal"' EXIT
check "install.sh names the packages of panel" test "$(packages_of panel)" = "${panel_packages[*]} "
check "install.sh installs the packages of dns" test "$(packages_of dns)" = "bind9 bind9-utils bind9-dnsutils "
old_help='Install postfix and dovecot when they are missing, point them at the mailboxes of keel and start them when this run installed them'
new_help=$(sed -n 's/^ *about = "\(Install postfix.*\)"$/\1/p' products/panel/src/setup/mod.rs)
stub_keel() {
  mkdir -p "$1/opt/bin"
  printf '%s\n' '#!/usr/bin/env bash' "case \"\$*\" in *--help) echo '$2'; exit $(( ${#2} == 0 ? 2 : 0 )) ;; esac" 'echo "keel $*" >>"$calls"' "exit $3" >"$1/opt/bin/current"
  chmod 0755 "$1/opt/bin/current"
}
signer_after() {
  local dir missed
  dir=$(mktemp -d)
  stub_keel "$dir" "$1" "$2"
  prepare_panel_under "$dir" 2>"$dir/said" || { rm -rf "$dir"; return 1; }
  missed=$(cat "$dir/mail-unsigned")
  printf '%s %s %s\n' "$(grep -c '^keel ' "$dir/calls")" "$missed" "$(grep -c 'goes unsigned' "$dir/said")"
  rm -rf "$dir"
}
check "install.sh does not ask a release that sets up the mail without the signer" test "$(signer_after "$old_help" 0)" = "0 0 0"
check "install.sh does not ask a release that sets up no mail" test "$(signer_after '' 0)" = "0 0 0"
check "a refused signer stops no installation and is said" test "$(signer_after "$new_help" 1)" = "1 1 1"
filtered_after() {
  local dir
  dir=$(mktemp -d)
  stub_keel "$dir" "$new_help" 0
  [ "$1" = none ] || : >"$dir/own-filter"
  prepare_panel_under "$dir" 2>/dev/null || { rm -rf "$dir"; return 1; }
  cat "$dir/mail-unsigned" "$dir/mail-filtered" | tr '\n' ' '
  rm -rf "$dir"
}
check "install.sh keeps for its report that the mail goes through a filter of the server" test "$(filtered_after some)" = "0 1 "
check "install.sh says nothing of a filter where there is none" test "$(filtered_after none)" = "0 0 "
stub_keel "$prepared" "$new_help" 0
if prepare_panel_under "$prepared"; then
  check "install.sh sets up the signer of the mail after the units of panel are started" recorded_before "$prepared" "systemctl restart ${panel_units[*]}" "keel panel setup mail"
  check "a signer that is set up needs nothing more" test "$(cat "$prepared/mail-unsigned")" = 0
  check "install.sh --product panel installs the packages of panel in one apt_install" recorded "$prepared" "apt_install ${panel_packages[*]}"
  check "install.sh answers the mailer question of postfix before the packages" grep -qF 'postfix postfix/main_mailer_type select Internet Site' "$prepared/debconf"
  check "install.sh enables the units of panel with the php-fpm unit found" recorded "$prepared" "systemctl enable ${panel_units[*]}"
  check "install.sh starts the units of panel after their configuration" recorded "$prepared" "systemctl restart ${panel_units[*]}"
  for unit in "${panel_units[@]}"; do
    check "install.sh finds $unit running" recorded "$prepared" "systemctl is-active --quiet $unit"
  done
  check "install.sh installs the packages before it enables the units" recorded_before "$prepared" "apt_install ${panel_packages[*]}" "systemctl enable ${panel_units[*]}"
  check "install.sh gives the transfer root to keel alone" recorded "$prepared" "install -d -m 0700 -o keel -g keel $prepared/transfer"
  check "install.sh gives the certificate root to root alone" recorded "$prepared" "install -d -m 0700 -o root -g root $prepared/certs"
  check "install.sh creates the mail user vmail without a login" recorded "$prepared" "useradd --system --home-dir $prepared/maildirs --no-create-home --shell /usr/sbin/nologin vmail"
  for map in domains mailboxes aliases; do
    check "install.sh builds the empty map keel-panel-$map" recorded "$prepared" "postmap hash:$prepared/mail/keel-panel-$map"
  done
  check "install.sh points postfix at the virtual mailboxes over LMTP" recorded "$prepared" "postconf -e virtual_mailbox_domains = hash:$prepared/mail/keel-panel-domains virtual_mailbox_maps = hash:$prepared/mail/keel-panel-mailboxes virtual_alias_maps = hash:$prepared/mail/keel-panel-aliases virtual_transport = lmtp:unix:private/dovecot-lmtp"
  check "install.sh points dovecot at the passwd-file of the panel" grep -qxF "  passwd_file_path = $prepared/dovecot/keel-panel-passwd" "$prepared/90-keel-panel.conf"
  check "install.sh points the INBOX of the panel mailboxes at the maildir root" grep -qxF "mail_inbox_path = ~/Maildir" "$prepared/90-keel-panel.conf"
  check "install.sh keeps the domain of the address for the lmtp lookups of the panel mailboxes" test "$(sed -n '/^protocol lmtp {$/,/^}$/p' "$prepared/90-keel-panel.conf")" = "$(printf 'protocol lmtp {\n  auth_username_format = %%{user | lower}\n}')"
  check "install.sh checks dovecot and postfix before it starts them" recorded_before "$prepared" "doveconf -n" "systemctl restart ${panel_units[*]}"
  check "install.sh points vsftpd at the per-account files of the panel" grep -qxF "user_config_dir=$prepared/ftp-users" "$prepared/vsftpd.conf"
  check "install.sh authenticates FTP through its PAM service" grep -qxF "pam_service_name=keel-panel-ftp" "$prepared/vsftpd.conf"
  check "the PAM service reads the user file of the panel" grep -qxF "auth required pam_pwdfile.so pwdfile=$prepared/ftp/keel-panel-passwd" "$prepared/pam.d/keel-panel-ftp"
  check "install.sh keeps the previous vsftpd.conf" grep -qxF "listen=NO" "$prepared/vsftpd.conf.orig"
  check "install.sh checks vsftpd.conf before it starts vsftpd" recorded_before "$prepared" "vsftpd $prepared/vsftpd.conf -v" "systemctl restart ${panel_units[*]}"
  drop_in=$prepared/keel.service.d/keel-panel.conf
  check "install.sh creates the drop-in directory of keel.service for root" recorded "$prepared" "install -d -m 0755 -o root -g root $prepared/keel.service.d"
  check "install.sh creates the drop-in of keel.service with mode 0644 for root" recorded "$prepared" "install -m 0644 -o root -g root /dev/null $drop_in"
  check "the drop-in of keel.service is a Service section naming the transfer root alone" test "$(cat "$drop_in")" = "$(printf '[Service]\nReadWritePaths=%s/transfer' "$prepared")"
  check "install.sh writes the drop-in of keel.service after the transfer root it names" recorded_before "$prepared" "install -d -m 0700 -o keel -g keel $prepared/transfer" "install -m 0644 -o root -g root /dev/null $drop_in"
else
  problem "install.sh --product panel did not prepare the host against the recording stubs"
fi
dns_include='include "/etc/bind/keel/keel-dns-zones.conf";'
dns_expected=$(printf '// existing\n%s' "$dns_include")
dns_prepared=$(mktemp -d)
if prepare_panel_under "$dns_prepared" dns; then
  check "install.sh --product dns installs the packages of dns in one apt_install" recorded "$dns_prepared" "apt_install bind9 bind9-utils bind9-dnsutils"
  check "install.sh --product dns creates the missing zone and include directories for root and the bind group" test "$(grep -cxF -e "install -d -m 0755 -o root -g bind $dns_prepared/zones" -e "install -d -m 0755 -o root -g bind $dns_prepared/keel" "$dns_prepared/calls")" = 2
  check "install.sh --product dns creates the index empty" test "$(wc -c <"$dns_prepared/keel/keel-dns-zones.conf" | tr -d ' ')" = 0
  check "install.sh --product dns keeps the existing line and adds the include once" test "$(cat "$dns_prepared/named.conf.local")" = "$dns_expected"
  check "named-checkconf -z sees the include and runs before systemctl enables named" recorded_before "$dns_prepared" "named-checkconf -z include-present" "systemctl enable --now named.service"
  check "install.sh --product dns writes no drop-in of keel.service" test ! -e "$dns_prepared/keel.service.d"
  printf 'zone marker\n' >"$dns_prepared/keel/keel-dns-zones.conf"
  if prepare_panel_under "$dns_prepared" dns; then
    check "a second run keeps the index that holds zones" test "$(cat "$dns_prepared/keel/keel-dns-zones.conf")" = "zone marker"
    check "a second run does not repeat the include line" test "$(cat "$dns_prepared/named.conf.local")" = "$dns_expected"
  else
    problem "install.sh --product dns did not prepare the host a second time"
  fi
else
  problem "install.sh --product dns did not prepare the host against the recording stubs"
fi
dns_bare=$(mktemp -d)
printf '// existing' >"$dns_bare/named.conf.local"
if prepare_panel_under "$dns_bare" dns && prepare_panel_under "$dns_bare" dns; then
  check "a named.conf.local without a final newline gets the include on a line of its own, once, on two runs" test "$(cat "$dns_bare/named.conf.local")" = "$dns_expected"
else
  problem "install.sh --product dns did not prepare a named.conf.local without a final newline"
fi
dns_refused=$(mktemp -d)
printf '// existing' >"$dns_refused/named.conf.local"
cp -p "$dns_refused/named.conf.local" "$dns_refused/before"
touch "$dns_refused/checkconf-fails"
if prepare_panel_under "$dns_refused" dns >/dev/null 2>&1; then
  problem "install.sh --product dns did not stop at a refused named-checkconf"
else
  check "a refused named-checkconf restores named.conf.local byte for byte" cmp -s "$dns_refused/before" "$dns_refused/named.conf.local"
fi
dns_absent=$(mktemp -d)
touch "$dns_absent/checkconf-fails" "$dns_absent/no-named-local"
if prepare_panel_under "$dns_absent" dns >/dev/null 2>&1; then
  problem "install.sh --product dns did not stop at a refused named-checkconf without a named.conf.local"
else
  check "a refused named-checkconf leaves a named.conf.local that was not there absent" test ! -e "$dns_absent/named.conf.local"
fi
dns_created=$(mktemp -d)
touch "$dns_created/no-named-local"
if prepare_panel_under "$dns_created" dns; then
  check "the named.conf.local this run creates gets mode 0644 and the group bind" test "$(grep -cxF -e "chmod 0644 $dns_created/named.conf.local" -e "chgrp bind $dns_created/named.conf.local" "$dns_created/calls")" = 2
else
  problem "install.sh --product dns did not prepare the host without a named.conf.local"
fi
dns_dirs=$(mktemp -d)
mkdir -p "$dns_dirs/zones" "$dns_dirs/keel"
if prepare_panel_under "$dns_dirs" dns; then
  check "install.sh --product dns leaves existing zone and include directories alone" test "$(grep -c 'install -d' "$dns_dirs/calls")" = 0
else
  problem "install.sh --product dns did not prepare the host with its directories in place"
fi
dns_port=$(mktemp -d)
touch "$dns_port/systemctl-fails"
if out=$(prepare_panel_under "$dns_port" dns 2>&1); then
  problem "install.sh --product dns did not stop when named does not start"
else
  check "a named that does not start points at its journal and at port 53" grep -qF "port 53" <<<"$out"
fi
rm -rf "$dns_prepared" "$dns_bare" "$dns_refused" "$dns_absent" "$dns_created" "$dns_dirs" "$dns_port"
vm_host() {
  local dir
  dir=$(mktemp -d)
  mkdir -p "$dir/volume" "$dir/net/br0/bridge" "$dir/opt/bin"
  printf 'ID=debian\nVERSION_ID="13"\nPRETTY_NAME="Debian GNU/Linux 13 (trixie)"\n' >"$dir/os-release"
  echo 0 >"$dir/net/br0/bridge/vlan_filtering"
  echo xfs >"$dir/file-system"
  printf '%s\n' "$dir"
}
vm_under() {
  local dir=$1 work=$2
  shift 2
  bash -c '
set -Eeuo pipefail
source deploy/install.sh
dir=$1
work=$2
shift 2
OPT=$dir/opt
OS_RELEASE=$dir/os-release
VM_KVM=/dev/null
[ ! -e "$dir/no-kvm" ] || VM_KVM=$dir/kvm
VM_OF_PROXMOX=$dir/pve
VM_INTERFACES=$dir/net
VM_LABELS=$dir/labels
VM_FSTAB=$dir/fstab
staged=$OPT/bin/current
version=1.2.3
tmp=$dir
export calls=$dir/calls
uname() { echo x86_64; }
stat() {
  case "$1 $2 ${!#}" in
    "-f -c "*) cat "$dir/file-system" ;;
    "-c %d /") echo 1 ;;
    *) if [ -e "$dir/of-the-system" ]; then echo 1; else echo 2; fi ;;
  esac
}
dpkg-query() {
  [ "${!#}" = "$(cat "$dir/package" 2>/dev/null)" ] || return 1
  echo installed
}
if [ "$work" = main ]; then
  tmp=$(mktemp -d)
  link_installed=1
  check_host() { check_vm_host; }
  certificate_fingerprint() { echo AA:BB; }
  setup_key() { echo kok_1; }
  hostname() { echo vm.example.net; }
  for call in confirm ensure_tools fetch_release ensure_postgres ensure_role_and_database ensure_user allot_uid_range check_peer_auth install_files install_policy prepare_dns install_units prepare_database start_service set_updates_channel; do
    eval "$call() { echo $call >>\"\$calls\"; }"
  done
  main "$@"
  exit
fi
parse_args "$@"
$work
[ -z "$vm_missing" ] || echo "missing: $vm_missing"
' bash "$dir" "$work" "$@" 2>&1
}
vm_refuses() {
  local dir=$1 work=$2 reason=$3 out
  shift 3
  if out=$(vm_under "$dir" "$work" "$@"); then
    return 1
  fi
  grep -qF -- "$reason" <<<"$out"
}
vm_dir=$(vm_host)
vm_flags=(--product vm --storage "local=$vm_dir/volume" --bridge br0:untagged)
check "install.sh --product vm takes a Debian 13 with KVM, an XFS volume and a bridge" vm_under "$vm_dir" check_vm_host "${vm_flags[@]}"
check "install.sh --product vm takes a server without a volume and a bridge" vm_under "$vm_dir" check_vm_host --product vm
check "install.sh takes --storage and --bridge with vm alone" vm_refuses "$vm_dir" : 'belong to the product vm' --product dns --bridge br0:untagged
for value in local 'a=b' 'a=/s$(x)'; do
  check "install.sh refuses --storage $value" vm_refuses "$vm_dir" : '--storage must be' --product vm --storage "$value"
done
for value in br0 br0:tagged ../br0:untagged; do
  check "install.sh refuses --bridge $value" vm_refuses "$vm_dir" : '--bridge must be' --product vm --bridge "$value"
done
check "install.sh --product vm names the commands that make a volume that is not there" vm_refuses "$vm_dir" check_vm_host "mkfs.xfs -L keel-vm /dev/DISK && mkdir -p $vm_dir/gone && " --product vm --storage "local=$vm_dir/gone"
mkdir "$vm_dir/labels"
touch "$vm_dir/labels/keel-vm"
check "install.sh --product vm gives a second volume a label of its own" vm_refuses "$vm_dir" check_vm_host "mkfs.xfs -L keel-vm-2 /dev/DISK && mkdir -p $vm_dir/gone && echo \"LABEL=keel-vm-2 " --product vm --storage "local=$vm_dir/gone"
echo 'LABEL=keel-vm-2 /srv/vm xfs defaults,nofail 0 0' >"$vm_dir/fstab"
check "install.sh --product vm takes no label /etc/fstab names already" vm_refuses "$vm_dir" check_vm_host 'mkfs.xfs -L keel-vm-3 /dev/DISK' --product vm --storage "local=$vm_dir/gone"
ln -s volume "$vm_dir/link"
check "install.sh --product vm refuses a storage that is a link" vm_refuses "$vm_dir" check_vm_host 'is a link or a file' --product vm --storage "local=$vm_dir/link"
check "install.sh --product vm refuses a bridge that is not there" vm_refuses "$vm_dir" check_vm_host 'there is no bridge br1' --product vm --bridge br1:untagged
check "install.sh --product vm refuses VLANs on a bridge that does not filter them" vm_refuses "$vm_dir" check_vm_host 'type bridge vlan_filtering 1' --product vm --bridge br0:120
echo 1 >"$vm_dir/net/br0/bridge/vlan_filtering"
check "install.sh --product vm takes VLANs on a bridge that filters them" vm_under "$vm_dir" check_vm_host --product vm --bridge br0:untagged:120
touch "$vm_dir/of-the-system"
check "install.sh --product vm refuses a directory on the volume of the system" vm_refuses "$vm_dir" check_vm_host 'on the volume of the system' "${vm_flags[@]}"
check "install.sh --product vm names the commands that make a volume for an empty directory" vm_refuses "$vm_dir" check_vm_host "&& mount $vm_dir/volume" "${vm_flags[@]}"
touch "$vm_dir/volume/file"
check "install.sh --product vm mounts no volume over files" vm_refuses "$vm_dir" check_vm_host "$vm_dir/volume holds files" "${vm_flags[@]}"
check "and names no command that would" test -z "$(vm_under "$vm_dir" check_vm_host "${vm_flags[@]}" | grep mkfs)"
rm "$vm_dir/of-the-system" "$vm_dir/volume/file"
echo ext2/ext3 >"$vm_dir/file-system"
check "install.sh --product vm refuses a volume that is not XFS" vm_refuses "$vm_dir" check_vm_host 'or on ext2/ext3' "${vm_flags[@]}"
touch "$vm_dir/no-kvm"
check "install.sh --product vm refuses a server without KVM" vm_refuses "$vm_dir" check_vm_host 'this server runs no machines; nothing is installed' --product vm
check "install.sh without vm asks nothing about machines" vm_under "$vm_dir" check_vm_host --product dns
rm "$vm_dir/no-kvm"
touch "$vm_dir/pve"
check "install.sh --product vm refuses a server with machines of another system" vm_refuses "$vm_dir" check_vm_host 'packages of its own; nothing is installed' --product vm
rm "$vm_dir/pve"
for package in $(sed -nE 's/^const OF_PROXMOX: .* = \[(.*)\];$/\1/p' products/vm/src/setup.rs | tr -d '",'); do
  echo "$package" >"$vm_dir/package"
  check "install.sh --product vm refuses a server with the package $package, as keel vm setup does" vm_refuses "$vm_dir" check_vm_host 'packages of its own; nothing is installed' --product vm
done
check "install.sh knows Proxmox VE by packages" test -e "$vm_dir/package"
rm -f "$vm_dir/package"
sed -i.bak 's/13/12/g' "$vm_dir/os-release"
check "install.sh --product vm refuses another system than Debian 13" vm_refuses "$vm_dir" check_vm_host 'proven on Debian 13 alone' --product vm
vm_keel() {
  printf '%s\n' '#!/usr/bin/env bash' 'echo "keel $*" >>"$calls"' "$1" >"$vm_dir/opt/bin/current"
  chmod 0755 "$vm_dir/opt/bin/current"
  : >"$vm_dir/calls"
}
vm_unready=$(sed -n "s/^VM_UNREADY='\(.*\)'$/\1/p" deploy/install.sh)
vm_keel "echo '${vm_unready}storages, bridges'"
check "install.sh keeps for its report what the server lacks for machines" test "$(vm_under "$vm_dir" prepare_vm "${vm_flags[@]}" | tail -n 1)" = 'missing: storages, bridges'
check "install.sh hands the storages and the bridges to keel vm setup" grep -qxF "keel vm setup --storage=local=$vm_dir/volume --bridge=br0:untagged" "$vm_dir/calls"
check "keel vm setup says so in the words install.sh looks for" grep -qF "\"$vm_unready{failing}\"" products/vm/src/setup.rs
check "keel vm setup names what is missing in the words install.sh looks for" grep -qF '"missing: {}: {}"' products/vm/src/setup.rs
check "keel vm setup says why it stops in the words install.sh looks for" grep -qF '"error: {fault}"' products/vm/src/command.rs
sed -i.bak 's/12/13/g' "$vm_dir/os-release"
vm_setup="keel vm setup --storage=local=$vm_dir/volume --bridge=br0:untagged"
vm_keel '[ "${!#}" != --help ] || exit 0
echo "missing: isolation: AppArmor is off"
echo "error: libvirt 11.3.0 is installed" >&2
echo "  run keel vm setup --source" >&2
exit 1'
echo xfs >"$vm_dir/file-system"
vm_ended=0
vm_under "$vm_dir" main --product vm,dns "${vm_flags[@]:2}" >"$vm_dir/out" || vm_ended=$?
check "install.sh goes on to the end when keel vm setup stops" test "$vm_ended" = 0
check "install.sh starts the panel after a keel vm setup that stopped, and prepares the other products before it" test "$(grep -xF -e prepare_dns -e start_service -e "$vm_setup" "$vm_dir/calls" | tr '\n' '|')" = "prepare_dns|$vm_setup|start_service|"
check "its report ends with the reasons and the command that finishes the server" test "$(tail -n 5 "$vm_dir/out")" = "  isolation: AppArmor is off
  libvirt 11.3.0 is installed
    run keel vm setup --source
Put that right and run this as root, with another --storage or --bridge when the reason is in one of them:
  $vm_setup"
check "its report has the setup link and does not call the machines ready" test "$(grep -cE '^  setup link: .*key=kok_1$|^  machines:     not ready' "$vm_dir/out")" = 2
vm_keel '[ "${!#}" = --help ]'
check "install.sh reports a keel vm setup that ends without a word" grep -qxF '  it ended without a reason; its lines are in the output above' <<<"$(vm_under "$vm_dir" main --product vm)"
vm_keel 'exit 1'
check "install.sh refuses a release without vm" vm_refuses "$vm_dir" check_vm_release 'keel 1.2.3 does not carry the product vm' --product vm
check "install.sh asks a release for vm only when it is chosen" vm_under "$vm_dir" check_vm_release --product dns
rm -rf "$vm_dir"
main_line() {
  sed -n '/^main() {$/,/^}$/p' deploy/install.sh | grep -nE "^  $1\$" | cut -d: -f1
}
check "install.sh checks the host before the confirmation" test "$(main_line check_host)" -lt "$(main_line confirm)"
check "install.sh asks for dovecot 2.4 after the confirmation" test "$(main_line confirm)" -lt "$(main_line check_panel_packages)"
check "install.sh asks for dovecot 2.4 before it installs anything" test "$(main_line check_panel_packages)" -lt "$(main_line ensure_tools)"
check "install.sh asks the release for vm before it installs Postgres" test "$(main_line check_vm_release)" -lt "$(main_line ensure_postgres)"
check "install.sh writes the drop-in of keel.service before it installs the units and reloads systemd" test "$(main_line prepare_products)" -lt "$(main_line install_units)"
check "install.sh starts keel.service after the units are installed and systemd is reloaded" test "$(main_line install_units)" -lt "$(main_line start_service)"
check "install.sh reloads systemd in the step that installs the units" test -n "$(sed -n '/^install_units() {/,/^}/p' deploy/install.sh | grep -x '  systemctl daemon-reload')"
check "install.sh starts keel.service in one place only" test "$(grep -c 'systemctl start keel.service' deploy/install.sh)" = "1"
check "uninstall.sh removes the drop-in of keel.service" grep -qF 'UNIT_DROP_INS=(keel-panel.conf)' deploy/uninstall.sh
check "the deploy README gives the operator the drop-in and the reload" test "$(grep -cF -e 'keel.service.d/keel-panel.conf' -e 'systemctl daemon-reload' deploy/README.md)" -ge 3
check "panel-vm.sh install proves the transfer root among the ReadWritePaths of the unit" grep -qF 'among the ReadWritePaths of $UNIT' hack/panel-vm.sh

node_ca=sha256:$(printf 'a%.0s' {1..64})
node_flags=(--node --version 1.4.0 --panel panel.example.net:1501 --ca "$node_ca")

refuses_node_flags() {
  local reason=$1 out
  shift
  if out=$(bash deploy/install.sh "$@" 2>&1 </dev/null); then
    return 1
  fi
  grep -qF -- "$reason" <<<"$out" && ! grep -qF -- '==>' <<<"$out"
}

run_node_install() {
  local dir=$1
  shift
  bash -c '
set -Eeuo pipefail
source deploy/install.sh
dir=$1
shift
calls=$dir/calls
: >"$calls"
export calls dir
record() { printf "%s\n" "$*" >>"$calls"; }
OPT=$dir/opt
ETC=$dir/etc
LIB=$dir/lib
RUN=$dir/run
UNIT_DIR=$dir/units
LINK=$dir/keel
AGENT_POLICY=$ETC/agent.yaml
NODE_DROP_IN_DIR=$UNIT_DIR/$NODE_AGENT_UNIT.d
NODE_DROP_IN=$NODE_DROP_IN_DIR/keel-node.conf
NODE_MARK=$OPT/node
NODE_CONFIG=$ETC/node.yaml
NODE_STATE=$dir/state
NODE_LOCK=$dir/lock
NODE_UPDATE=$OPT/node-update
NODE_AGENT_TIMEOUT=0
OS_RELEASE=$dir/os-release
SYSTEMD_BOOTED=$dir
SUBID_FILES=("$dir/subuid")
staged=$OPT/staging/keel
mkdir -p "$UNIT_DIR"
[ -e "$OS_RELEASE" ] || printf "ID=debian\nVERSION_ID=\"13\"\n" >"$OS_RELEASE"
id() { echo 0; }
uname() { case $1 in -s) echo Linux ;; *) echo x86_64 ;; esac; }
in_container() { return 1; }
need() { :; }
flock() { :; }
sync() { :; }
has_terminal() { [ ! -e "$dir/no-terminal" ]; }
getent() {
  [ -n "${2:-}" ] || return 0
  [ -e "$dir/$1" ] && cat "$dir/$1"
}
groupadd() { record groupadd "$@"; touch "$dir/group"; }
useradd() { record useradd "$@"; echo "keel:x:999:999::/nonexistent:/usr/sbin/nologin" >"$dir/passwd"; }
systemctl() {
  record systemctl "$@"
  [ "$1" = restart ] || return 0
  [ ! -e "$dir/cut-off" ] || kill -KILL $$
  if [ -e "$dir/hang-up" ]; then
    kill -HUP $$
    kill -PIPE $$
    exec >&- 2>&-
  fi
  [[ $(readlink "$OPT/bin/current") != "$OPT/versions/$(cat "$dir/broken" 2>/dev/null)/keel" ]]
}
journalctl() { :; }
verify_signed() { cp "$1" "$3"; }
agent_listens() { :; }
ensure_tools() { :; }
install() {
  local directories=0
  local -a paths=()
  while [ $# -gt 0 ]; do
    case $1 in
      -d) directories=1; shift ;;
      -m|-o|-g) shift 2 ;;
      *) paths+=("$1"); shift ;;
    esac
  done
  if [ "$directories" -eq 1 ]; then
    mkdir -p "${paths[@]}"
  else
    cp "${paths[0]}" "${paths[1]}"
  fi
}
hostname() { [ ! -e "$dir/panel-comes" ] || mkdir -p "$OPT/versions/1.3.0"; echo node.example.net; }
fetch_release() {
  record fetch_release
  [ ! -e "$dir/fetch-fails" ] || return 1
  tmp=$(mktemp -d)
  version=$requested_version
  mkdir -p "$OPT/staging/deploy"
  cp -R deploy/systemd "$OPT/staging/deploy/systemd"
  sed "s/1\.4\.0/$version/" "$dir/fake" >"$staged"
  chmod 0755 "$staged"
  printf "  \"min_upgrade_from\": \"%s\",\n  \"contract\": %s,\n" "$(cat "$dir/least" 2>/dev/null || echo 1.0.0)" "$(cat "$dir/contract" 2>/dev/null || echo 1)" >"$OPT/staging/manifest.json"
}
printf "%s\n" "#!/usr/bin/env bash" \
  "[ \"\$1\" != --version ] || { echo keel 1.4.0; exit; }" \
  "echo \"keel \$*\" >>\"\$calls\"" \
  "[ \"\$*\" != \"privileged update prune\" ] || printf \"%s\\\\n\" \"the fake prunes\" \"in two lines\"" \
  "[ \"\$*\" != \"privileged update prune\" ] || [ ! -e \"\$dir/opt/node-update\" ] || echo \"prune before the end\" >>\"\$calls\"" \
  "[ \"\$*\" != \"agent status\" ] || echo \"agent: answers on the socket\"" \
  "[ ! -e \"\$dir/fails\" ] || [[ \"\$*\" != \$(cat \"\$dir/fails\")* ]]" >"$dir/fake"
chmod 0755 "$dir/fake"
for call in ensure_postgres pg_sql ensure_role_and_database check_peer_auth apt_install install_files install_units prepare_database start_service set_updates_channel psql runuser; do
  eval "$call() { record forbidden $call; }"
done
main "$@"
' bash "$dir" "$@" 2>&1 </dev/null
}

node_order() {
  local last=0 line expected
  for expected in "$@"; do
    line=$(grep -nxF -- "$expected" "$node_dir/calls" | head -n 1 | cut -d: -f1)
    if [ -z "$line" ] || [ "$line" -le "$last" ]; then
      echo "  out of order or absent: $expected" >&2
      return 1
    fi
    last=$line
  done
}

prunes() {
  [ "$(grep -c '^keel privileged update prune$' "$node_dir/calls")" = "$1" ]
}

for script_help in --node --panel --ca --key-file; do
  check "install.sh --help names $script_help" lists_flag "$(bash deploy/install.sh --help)" "$script_help"
done
check "a node needs --panel and --ca" refuses_node_flags '--node needs --panel and --ca' --node --version 1.4.0 --panel panel.example.net:1501
check "a node needs the version of its panel" refuses_node_flags '--node needs --version' --node --panel panel.example.net:1501 --ca "$node_ca"
check "a node takes no --listen" refuses_node_flags '--listen does not go with --node' "${node_flags[@]}" --listen 0.0.0.0:1500
check "--panel without --node is refused" refuses_node_flags 'belong to --node' --product demo --panel panel.example.net:1501
check "a product without a part for a node is refused" refuses_node_flags 'the product dns has no part that works on a node' "${node_flags[@]}" --product dns
check "a file of the key that is not there is refused" refuses_node_flags 'is not a file' "${node_flags[@]}" --key-file /nonexistent/key
for address in 'panel.example.net' '-panel:1501' 'panel.example.net:0' 'panel.example.net:70000' 'a$(id):1501' $'panel\n:1501' '[::1:1501'; do
  check "the address of the panel $(printf '%q' "$address") is refused" refuses_node_flags '--panel ' --node --version 1.4.0 --ca "$node_ca" --panel "$address"
done
for authority in "${node_ca#sha256:}" "${node_ca}a" 'sha256:$(id)'; do
  check "the authority $authority is refused" refuses_node_flags '--ca must be' --node --version 1.4.0 --panel panel.example.net:1501 --ca "$authority"
done

node_dir=$(mktemp -d)
node_run=(run_node_install "$node_dir" "${node_flags[@]}" --product containers --yes)
node_enroll="keel agent enroll --panel=panel.example.net:1501 --ca=$node_ca"
echo "agent check --stage bare" >"$node_dir/fails"
check "a server that does not do for a node stops the installer" test -z "$("${node_run[@]}" >"$node_dir/out" && echo passed)"
check "that server is left clean" test ! -e "$node_dir/opt" -a ! -e "$node_dir/etc" -a ! -e "$node_dir/passwd" -a -z "$(ls -A "$node_dir/units")"
check "the installer says that nothing is left" grep -qF 'this attempt left nothing of keel on the host' "$node_dir/out"
echo "containers setup" >"$node_dir/fails"
check "a product that is not prepared stops the installer" test -z "$("${node_run[@]}" >"$node_dir/out" && echo passed)"
check "a node is not enrolled before its products are prepared" test "$(grep -c '^keel agent enroll' "$node_dir/calls")" = "0"
check "the installer says what is left and that the same command goes on" test "$(grep -cE 'left in place: .*keel-link\.service.*the unix user keel|run the same command again and it goes on' "$node_dir/out")" = "2"
check "the installer goes through the steps of a node in their order" node_order fetch_release \
  "keel agent check --stage bare --product=containers" "groupadd --system keel" \
  "useradd --system --gid keel --home-dir /nonexistent --no-create-home --shell /usr/sbin/nologin --comment keel keel" \
  "keel agent check --stage start" "systemctl daemon-reload" "systemctl enable keel-privileged.service" \
  "systemctl start keel-privileged.service" "keel containers setup"
rm "$node_dir/fails"
check "the same command goes on after a break" test -n "$("${node_run[@]}" >"$node_dir/out" && echo passed)"
check "it takes no step of a panel" test "$(grep -c '^forbidden' "$node_dir/calls")" = "0"
check "it removes no old versions" prunes 0
check "it neither fetches the release nor makes the user again" test "$(grep -cE '^(fetch_release|useradd|groupadd)' "$node_dir/calls")" = "0"
check "it prepares the products and enrols the server last" test "$(tail -n 1 "$node_dir/calls")" = "$node_enroll"
check "another version does not go on with the attempt of this one" grep -qF 'the command asks for 1.5.0' <<<"$(run_node_install "$node_dir" "${node_flags[@]}" --version 1.5.0 --yes)"
check "a node has neither a panel nor its directories" test ! -e "$node_dir/etc/config.yaml" -a ! -e "$node_dir/lib" -a ! -e "$node_dir/units/keel.service" -a ! -e "$node_dir/units/keel-update.path"
check "a node grants nothing but the range of its users" test "$(cat "$node_dir/etc/agent.yaml")" = "$(printf 'policy:\n  uid_range: { from: 100000, to: 165535 }')"
check "the drop-in of a node names nothing the agent does not answer" test "$(cat "$node_dir/units/keel-privileged.service.d/keel-node.conf")" = "$(printf '[Service]\nOOMScoreAdjust=-900')"
mv "$node_dir/opt/versions/1.4.0" "$node_dir/moved"
touch "$node_dir/fetch-fails"
check "a download that fails stops the installer of a node begun before" test -z "$("${node_run[@]}" >"$node_dir/out" && echo passed)"
check "it keeps the mark of a node whose policy and units are there and names them" test -f "$node_dir/opt/node" -a "$(grep -cE 'left in place: .*keel-privileged\.service' "$node_dir/out")" = "1" -a "$(grep -c 'left nothing of keel' "$node_dir/out")" = "0"
rm -rf "$node_dir/fetch-fails" "$node_dir/opt/versions/1.4.0"
mv "$node_dir/moved" "$node_dir/opt/versions/1.4.0"
printf 'version: 1\npanel: "panel.example.net:1501"\nca: "%s"\nnode: "01J9Q3W6B1R8N5X2K4T7M0V9Z3"\n' "$node_ca" >"$node_dir/etc/node.yaml"

node_kept_files() {
  cat "$node_dir/etc/node.yaml" "$node_dir/etc/agent.yaml"
}

node_links() {
  local link
  for link in current previous; do
    readlink "$node_dir/opt/bin/$link" | sed -E 's|.*/versions/(.*)/keel$|\1|'
  done | tr '\n' ' '
}

update_says() {
  local outcome=$1 text=$2 version=$3 code=0
  run_node_install "$node_dir" "${node_flags[@]}" --version "$version" --yes >"$node_dir/out" || code=1
  [ "$code" = "$outcome" ] && grep -qF -- "$text" "$node_dir/out"
}

node_files=$(node_kept_files)
check "the version a node has is not installed again" update_says 0 'is a node with keel 1.4.0 already; nothing was changed' 1.4.0
check "and no old versions are removed" prunes 0
check "a version older than that of the node is refused" update_says 1 'keel 1.3.0 is older than keel 1.4.0' 1.3.0
check "a release candidate is older than its release" update_says 1 'is older than keel 1.4.0' 1.4.0-rc.10
check "neither fetches a release nor restarts a service" test "$(grep -cE '^fetch_release|restart' "$node_dir/calls")" = "0"
check "the panel of another cluster does not update a node" grep -qF 'An update keeps the panel' <<<"$(run_node_install "$node_dir" "${node_flags[@]}" --version 1.5.0 --panel other.example.net:1501 --yes)"
check "another authority does not update a node" grep -qF 'An update keeps the panel' <<<"$(run_node_install "$node_dir" "${node_flags[@]}" --version 1.5.0 --ca "sha256:$(printf 'b%.0s' {1..64})" --yes)"
echo 1.4.1 >"$node_dir/least"
check "a release that does not update this version is refused" update_says 1 'updates keel 1.4.1 and newer' 1.5.0
rm "$node_dir/least"
echo "agent check --stage start" >"$node_dir/fails"
check "a release that does not take what is on the node is refused" update_says 1 'the node stays on keel 1.4.0 as it was' 1.5.0
rm "$node_dir/fails"
check "a refused release leaves nothing" test "$(ls "$node_dir/opt/versions")" = "1.4.0" -a ! -e "$node_dir/opt/staging" -a ! -e "$node_dir/opt/node-update" -a ! -L "$node_dir/opt/bin/previous"
echo 1.5.0 >"$node_dir/broken"
check "the first update that does not start gives way to the version before" update_says 1 'keel 1.5.0 did not start; the node is back on keel 1.4.0' 1.5.0
check "and leaves no previous version" test "$(node_links 2>/dev/null)" = "1.4.0 "
rm "$node_dir/broken"
touch "$node_dir/no-terminal"
check "a newer version is installed and no key is asked for" update_says 0 'keel 1.5.0 is installed' 1.5.0
rm "$node_dir/no-terminal"
check "an update checks the node before it restarts the agent and then the link" node_order fetch_release 'keel agent check --stage start' \
  'systemctl daemon-reload' 'systemctl restart keel-privileged.service' 'systemctl restart keel-link.service' 'keel agent status'
check "an update removes the old versions once" prunes 1
check "after the new one has started and the record is gone" test "$(tail -n 2 "$node_dir/calls")" = "$(printf 'keel agent status\nkeel privileged update prune')"
check "and before it reports" test "$(grep -oE '^in two lines|^keel 1\.5\.0 is installed' "$node_dir/out" | tr '\n' ' ')" = "in two lines keel 1.5.0 is installed "
check "an update neither enrols the node nor prepares its products" test "$(grep -cE 'agent enroll|containers setup|^forbidden' "$node_dir/calls")" = "0"
check "an update keeps the version before" test "$(node_links)" = "1.5.0 1.4.0 "
check "an update brings no unit of a panel" test ! -e "$node_dir/units/keel.service" -a ! -e "$node_dir/units/keel-update.path"
echo 1.6.0 >"$node_dir/broken"
check "a version that does not start gives way to the one before" update_says 1 'keel 1.6.0 did not start; the node is back on keel 1.5.0' 1.6.0
check "a return to the version before removes no old versions" prunes 0
check "both links are as they were" test "$(node_links)" = "1.5.0 1.4.0 " -a ! -e "$node_dir/opt/node-update"
touch "$node_dir/hang-up"
run_node_install "$node_dir" "${node_flags[@]}" --version 1.6.0 --yes >/dev/null 2>&1 || true
rm "$node_dir/hang-up"
check "a session that ends while the new version starts does not stop the way back" test "$(node_links)" = "1.5.0 1.4.0 " -a ! -e "$node_dir/opt/node-update" -a "$(grep -c '^systemctl restart keel-link.service' "$node_dir/calls")" = "1"
touch "$node_dir/cut-off"
check "an update is cut off by the death of the installer" test -z "$(run_node_install "$node_dir" "${node_flags[@]}" --version 1.6.0 --yes >/dev/null 2>&1 && echo passed)"
rm "$node_dir/cut-off"
check "a cut off update is recorded" test -f "$node_dir/opt/node-update" -a "$(node_links)" = "1.6.0 1.5.0 "
check "another version waits for the update that was cut off" update_says 1 'Finish it with --version 1.6.0 first' 1.7.0
check "the same command finishes it and still finds the way back" update_says 1 'the node is back on keel 1.5.0' 1.6.0
check "it does not fetch the release again" test "$(grep -c '^fetch_release' "$node_dir/calls")" = "0"
check "the links are those before the update that was cut off" test "$(node_links)" = "1.5.0 1.4.0 "
echo 2 >"$node_dir/contract"
check "a version of another contract stays although it does not start" update_says 1 'it stays the current version: the return would cross a contract boundary, from the contract 2 to 1' 1.6.0
check "and is the current one" test "$(node_links)" = "1.6.0 1.5.0 "
rm "$node_dir/contract" "$node_dir/broken"
echo "privileged update prune" >"$node_dir/fails"
check "an update is done although the old versions are not removed" update_says 0 'keel 1.7.0 is installed' 1.7.0
check "and one line says so" test "$(grep -E 'the fake prunes|in two lines' "$node_dir/out")" = "install.sh: warning: keel 1.7.0 did not remove the old versions under $node_dir/opt/versions: the fake prunes"
rm "$node_dir/fails"
check "no update touches what makes the server a node" test "$(node_kept_files)" = "$node_files"
rm "$node_dir/opt/node"
check "an installation of a panel is not taken for a node" grep -qF 'this host carries an installation' <<<"$("${node_run[@]}")"
rm -rf "$node_dir"

node_dir=$(mktemp -d)
mkdir -p "$node_dir/etc"
node_refusal() {
  grep -qF -- "$1" <<<"$(run_node_install "$node_dir" "${node_flags[@]}" --yes)" && [ ! -e "$node_dir/opt" ]
}
touch "$node_dir/etc/agent.yaml"
check "the policy of an earlier installation is not taken over" node_refusal 'may grant more than a node grants'
touch "$node_dir/etc/config.yaml"
check "a server of a panel is not made a node" node_refusal 'this server runs a panel'
rm "$node_dir/etc/config.yaml" "$node_dir/etc/agent.yaml"
echo "keel:x:1000:1000::/home/keel:/bin/bash" >"$node_dir/passwd"
check "an account of a person named keel is not given the way to the agent" node_refusal 'not an account of a service'
echo "keel:x:999:999::/home/keel:/bin/bash" >"$node_dir/passwd"
check "a system account keel somebody can log in to is refused" node_refusal 'has the shell "/bin/bash"'
rm "$node_dir/passwd"
touch "$node_dir/no-terminal"
check "without a terminal and a file there is no key" node_refusal 'give a file with it to --key-file'
rm "$node_dir/no-terminal"
printf 'ID=debian\nVERSION_ID="12"\n' >"$node_dir/os-release"
check "a node runs Debian 13 alone" node_refusal 'a node runs Debian 13'
rm "$node_dir/os-release"
touch "$node_dir/panel-comes"
check "an installation that came during the confirmation is refused" grep -qF 'this host carries an installation' <<<"$(run_node_install "$node_dir" "${node_flags[@]}" --yes)"
check "and it is not removed" test -d "$node_dir/opt/versions/1.3.0" -a ! -e "$node_dir/opt/node"
rm -rf "$node_dir"

uninstall_under() {
  bash -c '
eval "$(sed "\$d" deploy/uninstall.sh)"
set -Eeuo pipefail
dir=$1
OPT=$dir/opt ETC=$dir/etc LIB=$dir/lib SOFTWARE=$dir/software SCHEDULE=$dir/schedule AGENT=$dir/agent RUN=$dir/run AGENT_RUN=$dir/agent-run
UNIT_DIR=$dir/units
UNIT_DROP_IN_DIR=$UNIT_DIR/keel.service.d
NODE_DROP_IN_DIR=$UNIT_DIR/keel-privileged.service.d
NODE_DROP_IN=$NODE_DROP_IN_DIR/keel-node.conf
GUESTS_DROP_IN_DIR=$UNIT_DIR/keel-vm-guests.service.d
GUESTS_DROP_IN=$GUESTS_DROP_IN_DIR/keel-vm-storages.conf
NODE_STATE=$dir/state
JOBS_DROP_IN_DIR=$dir/jobs.d
TASK_LIMITS_DIR=$UNIT_DIR/keel-panel-.slice.d
TASK_LIMITS=$TASK_LIMITS_DIR/limits.conf
TASK_JOURNAL=$dir/journald@keel-tasks.conf
TASK_LOGS=("$dir/logs/"*.keel-tasks)
GUARD_LIB=$dir/guard
SOCKETS=("$dir/agent.sock")
has_systemd() { return 0; }
systemctl() {
  echo "systemctl $*" >>"$dir/calls"
  case $1 in
    list-unit-files) echo "$2 enabled" ;;
    is-active) [ -e "$dir/agent-stays" ] ;;
  esac
}
nft() {
  echo "nft $*" >>"$dir/calls"
  [ ! -e "$dir/no-$1" ] || return 1
  if [ "$1" = list ] && [ -e "$dir/table" ]; then
    printf "table inet %s\n" filter keel_guard
  fi
}
remove_service
remove_guard_setup
report_guard
[ "$2" = keep ] || remove_data
' bash "$1" "$2" >"$1/out" 2>&1
}
guard_warns() {
  uninstall_under "$node_dir" keep &&
    grep -qF 'warning: the firewall of keel may still close ports' "$node_dir/out" &&
    grep -qF -- "$1" "$node_dir/out" &&
    ! grep -qF 'starts with the firewall off' "$node_dir/out"
}

node_dir=$(mktemp -d)
mkdir -p "$node_dir/units/keel-privileged.service.d" "$node_dir/units/keel-vm-guests.service.d" "$node_dir/state"
touch "$node_dir/units/keel-vm-guests.service.d/keel-vm-storages.conf"
mkdir -p "$node_dir/guard/versions/a" "$node_dir/guard/versions/b"
ln -s versions/a "$node_dir/guard/current"
ln -s versions/b "$node_dir/guard/next"
ln -s versions/b "$node_dir/guard/asked"
touch "$node_dir/table"
mkdir -p "$node_dir/units/keel-panel-.slice.d" "$node_dir/logs/a.keel-tasks" "$node_dir/logs/a"
touch "$node_dir/units/keel-panel-.slice.d/limits.conf" "$node_dir/journald@keel-tasks.conf"
touch "$node_dir/units/keel-privileged.service.d/keel-node.conf" "$node_dir/state/identity.json" "$node_dir/units/keel-guard.service"
check "uninstall.sh runs on a node" uninstall_under "$node_dir" keep
check "uninstall.sh removes the drop-in of a node and keeps its key" test ! -e "$node_dir/units/keel-privileged.service.d" -a -f "$node_dir/state/identity.json"
check "uninstall.sh removes the drop-in of the unit of the guests" test ! -e "$node_dir/units/keel-vm-guests.service.d"
check "uninstall.sh removes the limits of the tasks of the accounts and keeps their output" test ! -e "$node_dir/units/keel-panel-.slice.d" -a ! -e "$node_dir/journald@keel-tasks.conf" -a -d "$node_dir/logs/a.keel-tasks"
check "uninstall.sh removes the unit of the firewall" test ! -e "$node_dir/units/keel-guard.service"
check "uninstall.sh keeps the versions of the rules and nothing that puts one of them in force" test "$(cd "$node_dir/guard" && echo * versions/*)" = "versions versions/a versions/b"
check "uninstall.sh says that the firewall goes off and what is kept" test "$(grep -cE '^==> turning the firewall of keel off$|^The versions of the rules of the firewall are kept in |^None of them is in force: ' "$node_dir/out")" = "3"
check "uninstall.sh warns of nothing when the firewall went off" test "$(grep -c '^warning: ' "$node_dir/out")" = "0"
check "uninstall.sh stops the agent, which puts the rules back, before it removes the table" test "$(grep -xE 'systemctl stop keel-(privileged|guard)\.service|nft delete table inet keel_guard' "$node_dir/calls" | tr '\n' '|')" = "systemctl stop keel-privileged.service|systemctl stop keel-guard.service|nft delete table inet keel_guard|"
touch "$node_dir/no-delete"
check "uninstall.sh goes on and warns when nft does not remove the table" guard_warns 'nft did not remove the table keel_guard'
rm "$node_dir/no-delete"
touch "$node_dir/agent-stays"
check "uninstall.sh goes on and warns when the agent does not stop" guard_warns 'keel-privileged.service still runs and may load rules again'
rm "$node_dir/agent-stays" "$node_dir/table"
mkdir "$node_dir/guard/current"
check "uninstall.sh goes on and warns when the rules in force stay" guard_warns "$node_dir/guard/current is not removed"
rmdir "$node_dir/guard/current"
touch "$node_dir/no-list"
check "uninstall.sh does not take a failing nft for a missing table" guard_warns 'nft does not say whether the table keel_guard is in the kernel'
rm "$node_dir/no-list"
check "uninstall.sh runs where the firewall is off" uninstall_under "$node_dir" keep
check "uninstall.sh does not speak of turning off a firewall that is off" test "$(grep -cE '^==> turning the firewall|^warning: ' "$node_dir/out")" = "0"
check "uninstall.sh --purge runs on a node" uninstall_under "$node_dir" purge
check "uninstall.sh --purge removes the rules of the firewall" test ! -e "$node_dir/guard"
check "uninstall.sh --purge removes the output of the tasks and no other journal" test ! -e "$node_dir/logs/a.keel-tasks" -a -d "$node_dir/logs/a"
check "uninstall.sh --purge removes the key of a node" test ! -e "$node_dir/state"
check "uninstall.sh names the paths install.sh --node makes" test "$(grep -cxE 'NODE_STATE=/var/lib/keel-link|NODE_DROP_IN=\$NODE_DROP_IN_DIR/keel-node\.conf' deploy/install.sh)" = "$(grep -cxE 'NODE_STATE=/var/lib/keel-link|NODE_DROP_IN=\$NODE_DROP_IN_DIR/keel-node\.conf' deploy/uninstall.sh)"
rm -rf "$node_dir"

blocks_under() {
  rm -f "$1/calls"
  bash -c '
eval "$(sed "\$d" deploy/uninstall.sh)"
set -Eeuo pipefail
dir=$1
GUARD_BLOCKS_LIB=$dir/blocks
GUARD_BLOCKS_RULES=$dir/fail2ban
has_systemd() { return 0; }
systemctl() { echo "systemctl $*" >>"$dir/calls"; }
fail2ban-client() { echo "fail2ban-client $*" >>"$dir/calls"; }
nft() {
  echo "nft $*" >>"$dir/calls"
  [ "$1" != list ] || cat "$dir/tables"
}
remove_guard_blocks
' bash "$1" >"$1/out" 2>&1
}
blocks_dir=$(mktemp -d)
protected() {
  mkdir -p "$blocks_dir/blocks" "$blocks_dir/fail2ban/"{jail.d,action.d,filter.d}
  echo "{\"format\":1,\"is_on\":true,\"was_running\":$1}" >"$blocks_dir/blocks/state.json"
  touch "$blocks_dir/fail2ban/jail.d/"{keel-guard,defaults-debian}.conf "$blocks_dir/fail2ban/action.d/keel-guard.conf" \
    "$blocks_dir/fail2ban/filter.d/keel-guard-"{mail,ftp}.conf
  printf 'table inet %s\n' keel_guard keel_guard_blocks >"$blocks_dir/tables"
}
blocks_calls() { grep -vE '^(nft list|systemctl (is-active|cat))' "$blocks_dir/calls" | tr '\n' '|'; }
protected false
check "uninstall.sh turns the protection from guessing off" blocks_under "$blocks_dir"
check "uninstall.sh leaves the jails of Debian and no file of the protection" test "$(cd "$blocks_dir" && find blocks fail2ban -type f 2>/dev/null)" = fail2ban/jail.d/defaults-debian.conf
check "uninstall.sh stops a fail2ban the protection started and removes its table" test "$(blocks_calls)" = "fail2ban-client unban --all|systemctl disable --now fail2ban.service|nft delete table inet keel_guard_blocks|"
protected true
check "uninstall.sh turns off a protection over a fail2ban that ran before" blocks_under "$blocks_dir"
check "uninstall.sh lets a fail2ban run on that ran before the protection" test "$(blocks_calls)" = "fail2ban-client unban --all|fail2ban-client reload --restart --all|nft delete table inet keel_guard_blocks|"
echo 'table inet keel_guard' >"$blocks_dir/tables"
check "uninstall.sh runs where no protection is on" blocks_under "$blocks_dir"
check "uninstall.sh does not touch fail2ban where no protection is on" test -z "$(blocks_calls)"
check "uninstall.sh names the files the protection writes" test "$(grep -ohE '"keel-guard(-mail|-ftp)?\.conf"' products/guard/crates/guard-rules/src/jails.rs | LC_ALL=C sort -u | tr -d '"\n')" = "keel-guard-ftp.confkeel-guard-mail.confkeel-guard.conf"
rm -rf "$blocks_dir"

run_uninstall() {
  local dir=$1
  shift
  PATH=$dir/bin:$PATH bash -c '
eval "$(sed "\$d" deploy/uninstall.sh)"
set -Eeuo pipefail
dir=$1
shift
OPT=$dir/opt ETC=$dir/etc LIB=$dir/lib SOFTWARE=$dir/software SCHEDULE=$dir/schedule AGENT=$dir/agent RUN=$dir/run AGENT_RUN=$dir/agent-run
NODE_CONFIG=$ETC/node.yaml
NODE_STATE=$dir/state
UNIT_DIR=$dir/units
LINK=$dir/keel
GUARD_LIB=$dir/guard
TASK_LOGS=("$dir/logs/"*.keel-tasks)
id() { echo 0; }
nft() { return 1; }
has_containers_setup() { return 1; }
for call in remove_service remove_guard_setup remove_guard_blocks remove_container_units drop_database remove_user; do
  eval "$call() { echo call $call; }"
done
main "$@"
' bash "$dir" "$@" 2>&1 </dev/null
}

node_dir=$(mktemp -d)
mkdir -p "$node_dir/etc" "$node_dir/state" "$node_dir/opt/bin" "$node_dir/bin" "$node_dir/schedule/accounts"
touch "$node_dir/etc/node.yaml" "$node_dir/state/identity.json" "$node_dir/schedule/accounts/alice.json"
printf '%s\n' '#!/usr/bin/env bash' 'shift' 'exec "$@"' >"$node_dir/bin/timeout"
printf '%s\n' '#!/usr/bin/env bash' 'echo "asked $*"' "exit \$(cat '$node_dir/answer')" >"$node_dir/opt/bin/current"
chmod 0755 "$node_dir/bin/timeout" "$node_dir/opt/bin/current"
uninstall_refuses() {
  local reason=$1 out
  shift
  if out=$(run_uninstall "$node_dir" --yes "$@"); then
    return 1
  fi
  grep -qF -- "$reason" <<<"$out" && ! grep -q '^call' <<<"$out" && [ -x "$node_dir/opt/bin/current" ]
}
echo 1 >"$node_dir/answer"
check "uninstall.sh stops on a node that is not empty" uninstall_refuses 'this node is not empty' --purge
echo 124 >"$node_dir/answer"
check "uninstall.sh stops when the check of a node does not answer" uninstall_refuses 'did not answer (exit 124)'
mv "$node_dir/opt/bin/current" "$node_dir/moved"
check "uninstall.sh stops when there is no binary to ask" grep -qF 'there is no keel at' <<<"$(run_uninstall "$node_dir" --yes)"
mv "$node_dir/moved" "$node_dir/opt/bin/current"
echo 0 >"$node_dir/answer"
node_out=$(run_uninstall "$node_dir" --yes)
check "uninstall.sh asks an empty node before it stops anything" test "$(grep -E '^(asked|call)' <<<"$node_out" | head -n 2 | tr '\n' ' ')" = "asked agent check --stage empty call remove_service "
check "uninstall.sh tells to remove the node in the panel" grep -qF 'remove it there as well' <<<"$node_out"
check "uninstall.sh keeps the tasks the accounts run by the clock" test -f "$node_dir/schedule/accounts/alice.json"
check "uninstall.sh keeps the key of the node" test -f "$node_dir/state/identity.json" -a ! -e "$node_dir/opt"
node_out=$(run_uninstall "$node_dir" --yes --purge --with-machines)
check "uninstall.sh --purge removes the tasks the accounts run by the clock" test ! -e "$node_dir/schedule"
check "uninstall.sh --with-machines goes on without the check" test "$(grep -c '^asked' <<<"$node_out") $(grep -c '^call remove_service' <<<"$node_out")" = "0 1"
check "uninstall.sh --purge says that a node comes back by a new invitation alone" grep -qF 'only by a new invitation' <<<"$node_out"
check "uninstall.sh --purge removes the key of a node and drops no database there" test ! -e "$node_dir/state" -a "$(grep -c '^call drop_database' <<<"$node_out")" = "0"
mkdir -p "$node_dir/etc" "$node_dir/opt/bin"
touch "$node_dir/etc/node.yaml" "$node_dir/etc/config.yaml"
node_out=$(run_uninstall "$node_dir" --yes --purge)
check "uninstall.sh takes a panel with a node.yaml left beside its config.yaml for a panel" test "$(grep -cE '^asked|panel still lists' <<<"$node_out") $(grep -c '^call drop_database' <<<"$node_out")" = "0 1"
rm -rf "$node_dir"
for file in deploy/systemd/*; do
  check "uninstall.sh removes ${file##*/} wherever it was installed" grep -qE "^(CONTAINER_|GUARD_|MAIL_|WEBMAIL_)?UNITS=\\(.*\\b${file##*/}\\b" deploy/uninstall.sh
done

remove_signer_under() {
  bash -c '
eval "$(sed "\$d" deploy/uninstall.sh)"
set -Eeuo pipefail
dir=$1
UNIT_DIR=$dir/units
MASTER_CF=$dir/master.cf
MAIL_FILTER_FILES=("$dir/filter")
has_systemd() { return 0; }
systemctl() {
  echo "$*" >>"$dir/calls"
  [ "$1" != reload ] || [ ! -e "$dir/reload-fails" ]
}
postfix() { :; }
postconf() {
  [ ! -e "$dir/postconf-fails" ] || [ "$1" != -P ] || return 1
  case "$1 $2" in
    "-h "*) [ ! -e "$dir/main-names" ] || echo keel-cleanup ;;
    "-P -X") sed -i.old "/^  -o cleanup_service_name=keel-cleanup$/d" "$MASTER_CF" ;;
    "-M -X") sed -i.old "/^keel-cleanup /,\$d" "$MASTER_CF" ;;
    "-P "*) sed -n "s|^  -o cleanup_service_name=|pickup/unix/cleanup_service_name = |p" "$MASTER_CF" ;;
    "-M "*) grep "^keel-cleanup " "$MASTER_CF" ;;
  esac
}
remove_mail_filter
' bash "$1" >/dev/null 2>"$1/said"
}
signer_left() {
  printf '%s %s %s\n' "$([ -e "$1/filter/origin" ] && echo files || echo none)" \
    "$(grep -c keel-cleanup "$1/master.cf")" "$(grep -c '^reload postfix.service$' "$1/calls")"
}
mail_dir=$(mktemp -d)
mkdir -p "$mail_dir/filter" "$mail_dir/units"
touch "$mail_dir/filter/origin" "$mail_dir/calls" "$mail_dir/postconf-fails"
printf '%s\n' 'pickup unix n - y 60 1 pickup' '  -o cleanup_service_name=keel-cleanup' '# not keel' 'keel-cleanup unix n - n - 0 cleanup' '  -v' >"$mail_dir/master.cf"
remove_signer_under "$mail_dir"
check "uninstall.sh keeps the files of the signer while postconf fails and master.cf names them" test "$(signer_left "$mail_dir")" = "files 2 0"
check "and says that they stay" grep -qF 'stay' "$mail_dir/said"
rm "$mail_dir/postconf-fails"
touch "$mail_dir/main-names"
remove_signer_under "$mail_dir"
check "uninstall.sh takes nothing out while main.cf names the service of the signer" test "$(signer_left "$mail_dir")" = "files 2 0"
rm "$mail_dir/main-names"
touch "$mail_dir/reload-fails"
remove_signer_under "$mail_dir"
check "uninstall.sh keeps the files of the signer when postfix is not reloaded" test "$(signer_left "$mail_dir")" = "files 0 1"
rm "$mail_dir/reload-fails"
printf '# keel-cleanup was here\n' >>"$mail_dir/master.cf"
remove_signer_under "$mail_dir"
check "a second uninstall.sh reloads postfix and then removes them" test "$(signer_left "$mail_dir")" = "none 1 2"
rm -rf "$mail_dir"
services_of_keel() {
  bash -c '
eval "$(sed "\$d" deploy/uninstall.sh)"
set -Eeuo pipefail
postconf() {
  case "$1 $2" in
    "-P submissions/inet/syslog_name") echo "$2 = postfix/keel-submissions" ;;
    "-P submission/inet/syslog_name") echo "$2 = postfix/submission" ;;
    "-P keel-webmail/unix/syslog_name") echo "$2 = postfix/keel-webmail" ;;
    "-M keel-submit-cleanup/unix") echo "keel-submit-cleanup unix n - n - 0 cleanup" ;;
  esac
}
mail_programs
' | tr '\n' ' '
}
check "uninstall.sh takes out the services of keel, that of the mail client too, and not that of another program" test "$(services_of_keel)" = "submissions/inet keel-webmail/unix keel-submit-cleanup/unix "

remove_webmail_under() {
  bash -c '
eval "$(sed "\$d" deploy/uninstall.sh)"
set -Eeuo pipefail
dir=$1
UNIT_DIR=$dir/units
WEBMAIL_DROP_IN=$dir/91.conf
WEBMAIL_FILES=("$dir/tmpfiles.conf" "$dir/run")
WEBMAIL_LIB=$dir/lib
has_systemd() { return 0; }
systemctl() {
  echo "$* $([ -e "$dir/91.conf" ] && echo with || echo without) $([ -e "$dir/run" ] && echo run)" >>"$dir/calls"
  [ "$1" != is-active ] || [ -e "$dir/active" ] || return 3
  [ "$1" != restart ] || [ ! -e "$dir/restart-fails" ]
}
getent() { [ "$2" = keel-webmail ]; }
userdel() { echo "userdel $*" >>"$dir/calls"; }
remove_webmail
[ ! -e "$dir/purge" ] || remove_webmail_data
' bash "$1" >/dev/null 2>"$1/said"
}
for state in active stopped restart-fails bare; do
  web_dir=$(mktemp -d)
  mkdir -p "$web_dir/units" "$web_dir/lib"
  touch "$web_dir/units/keel-webmail"{,-submit}.service "$web_dir/units/keel-webmail-submit.socket" "$web_dir/calls" "$web_dir/$state"
  if [ "$state" != bare ]; then
    mkdir "$web_dir/run"
    touch "$web_dir/91.conf" "$web_dir/tmpfiles.conf"
  fi
  if [ "$state" = restart-fails ]; then touch "$web_dir/active"; fi
  remove_webmail_under "$web_dir"
  case $state in
    active | restart-fails) turned='restart dovecot.service without run,' ;;
    *) turned='' ;;
  esac
  check "uninstall.sh closes dovecot to the client before it takes away what the client uses ($state)" test "$(grep -E '^(restart|stop keel)' "$web_dir/calls" | sed 's/ $//' | tr '\n' ',')" = "${turned}$(for unit in .service -submit.socket -submit.service; do printf 'stop keel-webmail%s without%s,' "$unit" "$([ "$state" = bare ] || echo ' run')"; done)"
  check "and leaves the sessions alone without --purge ($state)" test "$(cd "$web_dir" && echo units/* run* lib 91* tmpfiles*)" = 'units/* run* lib 91* tmpfiles*'
  check "and says when dovecot has not come back ($state)" test "$(grep -c 'dovecot has not come back' "$web_dir/said")" = "$([ "$state" = restart-fails ] && echo 1 || echo 0)"
  touch "$web_dir/purge"
  remove_webmail_under "$web_dir"
  check "uninstall.sh --purge removes the sessions and the user of the client ($state)" test "$([ -e "$web_dir/lib" ] && echo kept || echo gone) $(grep -c '^userdel keel-webmail$' "$web_dir/calls")" = "gone 1"
  rm -rf "$web_dir"
done
check "uninstall.sh names the files the setup of the client writes" grep -qF "const WEBMAIL_DROP_IN: &str = \"$(sed -n 's/^WEBMAIL_DROP_IN=//p' deploy/uninstall.sh)\"" products/panel/src/setup/mail.rs

remove_access_under() {
  bash -c '
eval "$(sed "\$d" deploy/uninstall.sh)"
set -Eeuo pipefail
dir=$1
ACCESS_RULES=$dir/rules.conf
ACCESS_LIB=$dir/lib
ACCESS_KEYS=$dir/lib/keys
if [ -e "$dir/root" ] || [ -e "$dir/lists" ] || [ -e "$dir/named" ]; then SSH_CONNECTION="10.0.0.1 40000 10.0.0.2 22"; else unset SSH_CONNECTION; fi
login_of_this_session() { echo 0; }
command() { [ "$*" != "-v ss" ] || [ ! -e "$dir/unseen" ]; }
has_systemd() { return 0; }
systemctl() {
  echo "$*" >>"$dir/calls"
  case "$*" in
    *is-active*ssh.socket) [ -e "$dir/socket" ] || [ -e "$dir/kills" ] ;;
    *is-active*ssh.service)
      [ ! -e "$dir/stopped" ] || return 3
      [ ! -e "$dir/dies" ] && [ ! -e "$dir/lost" ] || ! grep -q "^reload ssh.service$" "$dir/calls"
      ;;
    *MainPID*) echo $$ ;;
    *KillMode*) if [ -e "$dir/kills" ]; then echo control-group; else echo process; fi ;;
    *Listen*) echo "[::]:2222 (Stream)" ;;
    *ControlGroup*) echo /system.slice/ssh.service ;;
  esac
}
ss() {
  local made_by=/system.slice/ssh.service others= address=127.0.0.1:2223
  if [ -e "$dir/left" ] || [ -e "$dir/taken" ]; then made_by=/init.scope; fi
  if [ -e "$dir/socket" ]; then others=",(\"systemd\",pid=1,fd=40)"; fi
  printf "LISTEN 0 128 *:22 *:* users:((\"sshd\",pid=$$,fd=3)%s) cgroup:%s\n" "$others" "$made_by"
  if [ -e "$dir/uncovered" ]; then
    printf "LISTEN 0 128 %s 0.0.0.0:* users:((\"sshd\",pid=$$,fd=4)) cgroup:%s\n" "$address" "$made_by"
  fi
  printf "LISTEN 0 128 0.0.0.0:2224 0.0.0.0:* users:((\"other\",pid=7,fd=4)) cgroup:/\n"
}
sshd() {
  [ ! -e "$dir/broken" ] || return 255
  if [ "$1" != -T ]; then return; fi
  printf "port 22\nlistenaddress [::]:22\nlistenaddress 0.0.0.0:22\n"
  if [ -e "$dir/root" ] && [[ $3 == *,addr=10.0.0.1,* ]]; then echo "permitrootlogin no"; else echo "permitrootlogin yes"; fi
  echo "passwordauthentication yes"
  if [ -e "$dir/lists" ]; then printf "allowusers anna\nallowusers root@10.0.0.1\n"; fi
  if [ -e "$dir/named" ]; then printf "allowusers anna\nallowusers root\ndenygroups guests\n"; fi
  if [ -e "$dir/taken" ]; then echo "listenaddress 127.0.0.1:2224"; fi
}
sshd_answers() {
  printf "asked %s\n" "$1" >>"$dir/calls"
  [ ! -e "$dir/lost" ] || return 1
  [ ! -e "$dir/dies" ] || grep -q "^start ssh.service$" "$dir/calls"
}
sshd_greets() {
  [ "$1" != ::1 ] || return 1
  [ ! -e "$dir/dies" ] || ! grep -q "^reload ssh.service$" "$dir/calls"
}
getent() { [ "$2" = keel-panel-clients ]; }
groupdel() { echo "groupdel $*" >>"$dir/calls"; }
remove_access
' bash "$1" >"$1/told" 2>"$1/said"
}
access_left() {
  printf '%s %s\n' "$(cd "$1" && find rules* lib 2>/dev/null | sort | tr '\n' ',')" \
    "$(grep -E '^(reload|restart|stop|start|asked|groupdel) ' "$1/calls" | tr '\n' ',')"
}
for state in ready stopped broken socket left kills dies lost uncovered taken unseen root lists named changed; do
  ssh_dir=$(mktemp -d)
  mkdir -p "$ssh_dir/lib/keys" "$ssh_dir/lib/roots/shop/files"
  cp products/panel/src/setup/ssh/keel-panel-access.conf "$ssh_dir/rules.conf"
  touch "$ssh_dir/lib/keys/shop" "$ssh_dir/calls" "$ssh_dir/$state"
  if [ "$state" = changed ]; then
    echo 'PermitRootLogin yes' >>"$ssh_dir/rules.conf"
    echo kept >"$ssh_dir/rules.changed"
  fi
  remove_access_under "$ssh_dir"
  still=0
  kept=''
  case $state in
    lost) turned='reload ssh.service,asked 127.0.0.1 22,asked 127.0.0.1 22,' ;;
    ready|named) turned='reload ssh.service,asked 127.0.0.1 22,' ;;
    socket) turned='stop ssh.service,asked 127.0.0.1 2222,' ;;
    left) turned='restart ssh.service,asked 127.0.0.1 22,' ;;
    dies) turned='reload ssh.service,asked 127.0.0.1 22,start ssh.service,asked 127.0.0.1 22,' ;;
    stopped) turned='' ;;
    changed) turned='' still=1 kept=,rules.changed,rules.changed.2 ;;
    *) turned='' still=1 ;;
  esac
  check "uninstall.sh --purge takes the rules of SSH back ($state) and never empties the directory of a site" test "$(access_left "$ssh_dir")" = "lib,lib/roots,lib/roots/shop,lib/roots/shop/files$kept, ${turned}groupdel keel-panel-clients,"
  check "and warns about the entry the sites get back ($state)" grep -qF 'log in over SSH the way the rest of sshd_config allows again' "$ssh_dir/said"
  check "and says when sshd has not read its files again ($state)" test "$(grep -c 'sshd has not been made to read its files again' "$ssh_dir/said")" = "$still"
  check "and says before it reads them what they say of root ($state)" test "$(grep -c 'for root they say permitrootlogin yes, passwordauthentication yes' "$ssh_dir/told")" = "$([ -z "$turned" ] && echo 0 || echo 1)"
  case $state in
    uncovered) check "and names the address sshd would close" grep -qF 'it listens on 127.0.0.1:2223, which' "$ssh_dir/said" ;;
    taken) check "and names the address sshd could not open" grep -qF 'its files name 127.0.0.1:2224, and' "$ssh_dir/said" ;;
    unseen) check "and names the package of ss" grep -qF 'apt-get install iproute2' "$ssh_dir/said" ;;
    root) check "and says that root would be shut out" grep -qF 'its files say permitrootlogin no, which' "$ssh_dir/said" ;;
    lists) check "and names the list root may not be on" grep -qF 'its files say allowusers anna, allowusers root@10.0.0.1, which' "$ssh_dir/said" ;;
    named) check "and names the lists in the note" grep -qF 'yes, allowusers anna, allowusers root, denygroups guests' "$ssh_dir/told" ;;
    changed)
      check "and keeps the lines of somebody else beside, over no other file" test "$(cat "$ssh_dir/rules.changed") $(tail -n 1 "$ssh_dir/rules.changed.2")" = 'kept PermitRootLogin yes'
      check "and names the file" grep -qF "kept as $ssh_dir/rules.changed.2," "$ssh_dir/said"
      ;;
  esac
  rm -rf "$ssh_dir"
done
check "uninstall.sh removes the rules of SSH with --purge alone" test "$(grep -c '^ *remove_access$' deploy/uninstall.sh) $(uninstall_line '    remove_access')" = "1 $(($(uninstall_line '    remove_mail_keys') + 1))"
check "uninstall.sh knows the sum of the rules the setup writes" grep -qE "^ACCESS_RULES_SUMS=\(.*\b$(sha256sum <products/panel/src/setup/ssh/keel-panel-access.conf | cut -d' ' -f1)\b.*\)\$" deploy/uninstall.sh
check "uninstall.sh names the rules the setup writes" grep -qF "const DROP_IN: &str = \"$(sed -n 's/^ACCESS_RULES=//p' deploy/uninstall.sh)\"" products/panel/src/setup/ssh.rs

node_part=$(sed -n '/^check_node_args() {/,/^main() {/p' deploy/install.sh)
check "the installer of a node never names Postgres" test "$(grep -ciE 'postgres|psql|pg_|run_keel|keel-update|keel\.service' <<<"$node_part")" = "0"
check "the installer of a node evaluates nothing it is given" test "$(grep -cE '\beval\b|bash -c|sh -c' <<<"$node_part")" = "0"
check "keel agent status says that the agent answers in the words the installer looks for" test "$(grep -cE '"agent: answers on \{\}"|, and the agent that answers is ' crates/keel/src/agent/status.rs)" -ge 2
check "the step of enrolling is a command of the binary with the flags the installer gives" test "$("$keel" agent enroll --help | grep -cE '^ +--(panel|ca|key-file) ')" = "3"
check "the checks of a server know the stages and the products the installer names" test "$("$keel" agent check --help | grep -cE '^ +--(stage|product) ')" = "2"
check "the binary refuses a product it does not carry" test "$("$keel" agent check --stage bare --product=nosuch >/dev/null 2>&1; echo $?)" = "2"
check "the binary prepares a server for containers" bash -c '"$1" containers setup --help >/dev/null' bash "$keel"
check "the binary of a release does not carry the firewall yet" bash -c '! "$1" guard status >/dev/null 2>&1 && ! "$1" --help | grep -qw guard' bash "$keel"

if [ "$problems" -gt 0 ]; then
  echo "$problems problem(s)" >&2
  exit 1
fi
echo "the installer is checked"
