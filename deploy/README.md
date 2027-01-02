# Installing keel

`install.sh` is the one way a keel installation reaches a host. It installs from the signed
release channel and creates nothing the design leaves to the kernel. This file is the operator's
manual of an installation: the installer, the processes and the host agent, KeelDNS on bind,
updates, backups, diagnostics and what the operator proves on a machine. The design of the whole
operator plane is in [../docs/design/09-operations.md](../docs/design/09-operations.md) and the
root boundary in [../docs/design/06-host.md](../docs/design/06-host.md).

## Requirements

- A clean Debian 12 or newer, or Ubuntu 24.04 or newer, booted with systemd, not a container.
  A host that already carries `/opt/keel` or `/var/lib/keel` is refused.
- KeelPanel needs Debian 13 or newer, because it needs dovecot 2.4; KeelDNS installs on Debian 12
  and Ubuntu 24.04 and newer as well. With `panel` among the products the installer runs
  `apt-get update` once the run is confirmed and refuses a host whose package sources offer an
  older `dovecot-core`, before it installs anything.
- KeelPanel needs a host without mail of its own. With `panel` among the products the installer
  stops before the confirmation, with nothing installed or changed and with `--yes` as well, and
  lists everything it found: a `virtual_mailbox_domains`, `virtual_mailbox_maps`,
  `virtual_alias_maps`, `virtual_transport` or `virtual_maps` of postfix that is neither the
  default nor the value the installer writes, and, where `dovecot-core` is installed without
  `90-keel-panel.conf`, a file of `/etc/dovecot` that `ucfq` does not report as unmodified and an
  account with a uid of 1000 or more that has mail in `/var/mail` or a `~/mail` directory. The
  panel's configuration would replace those settings and hide that mail from IMAP. Install KeelPanel
  on a clean server; `--product dns` installs on such a host too.
- KeelVM needs Debian 13 on `x86_64` with `/dev/kvm`, and not Proxmox VE. With `vm` among the products the
  installer looks at that and at every `--storage` and `--bridge` before the confirmation, and stops with
  nothing installed when one of them does not do. What only `keel vm setup` finds out later does not stop
  the installation: the panel is installed and works, and the report ends with the reason and the command that
  finishes the server, see [A server for machines](#a-server-for-machines).
- Root.
- `x86_64`: the channel publishes `keel-<ver>-x86_64-linux-musl.tar.zst` alone. Another
  architecture takes a build of its own through `--binary`.
- Network access to the channel (`https://dl.globalart.hu/keel/`) and to the distribution's
  package mirror when Postgres is not installed yet; `curl`, `ca-certificates` and `openssl`
  are installed when they are missing, since the installer verifies the release manifest with
  `openssl` and waits for readiness over https.

## Installing

```
curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product dns --yes
```

The script is bash; piped into a plain `sh` it stops at once and prints this line instead of
failing half way through.

The script at the channel root is `deploy/install.sh` of the released commit with the public
release key embedded by `hack/release.py`; the same script is inside every release archive under
`deploy/`. From a checkout, `deploy/install.sh --product demo` does the same with the key
committed in the script, which `hack/check-install.sh` compares with
`crates/release/keys/release.pub`.

Flags:

| Flag | Meaning | Default |
|---|---|---|
| `--product <id>[,<id>]` | bundles to enable; the binary must carry each of them | required |
| `--channel <name>` | the release channel to read, `stable` or `beta`; the panel takes its updates from it too, see [The update channel](#the-update-channel) | `stable` |
| `--channel-url <url>` | the address of the channel, `https://`; a plain `http://` address is refused unless `--insecure-rehearsal-channel` names it a rehearsal | `https://dl.globalart.hu/keel/` |
| `--insecure-rehearsal-channel` | admit an `http://` `--channel-url` for a rehearsal channel on a network you trust, with a warning (the signature protects the release either way, but not against an old signed head replayed until it expires), and write `update: { channel_url: <that address>, insecure_rehearsal_channel: true }` into `/etc/keel/config.yaml`; with an `https://` address it writes nothing about the rehearsal | off |
| `--version <ver>` | a version of the channel (`versions/<ver>/manifest.json`) instead of the head | the head of the channel |
| `--release-key <file>` | a public key file (`ed25519 <base64> [comment]`) in place of the embedded key, for a rehearsal channel signed with a rehearsal pair | the embedded key |
| `--binary <path\|url>` | a bare `keel` binary or the tar.zst artifact of the Build workflow, or an https URL of either, in place of the channel; a `.sha256` file next to it is verified, no manifest signature is | the channel |
| `--listen <addr:port>` | listen address written to `config.yaml` when it differs from the kernel's default `127.0.0.1:1500`; `<ipv4>:<port>` or `[<ipv6>]:<port>` | `0.0.0.0:1500` |
| `--storage <name>=<directory>` | with `vm`: a directory on an XFS volume of its own for the disks of machines; may be repeated | the XFS volumes mounted right under `/var/lib/keel-vm` |
| `--bridge <name>[:untagged][:<VLANs>]` | with `vm`: a bridge machines join and the VLANs they may use on it; may be repeated | the only bridge with a network card |
| `--node` | make this server a node of a panel installed elsewhere, see [Installing a node](#installing-a-node) | off |
| `--panel <host:port>` | with `--node`: the address the node calls its panel at | required with `--node` |
| `--ca sha256:<hex>` | with `--node`: the fingerprint of the authority of the panel | required with `--node` |
| `--key-file <file>` | with `--node`: the file with the one-time key | the terminal asks |
| `--yes` | do not ask for confirmation | asks |

The installer prints the https address, the certificate fingerprint and the one-time setup link
at the end. Every step announces itself with `==>`; a failure names the step and exits non-zero.

The binary of the channel and the artifact of the Build workflow carry `dns` and `panel` and no
`demo`; a plain `cargo build --release -p keel-bin` carries the default features, `demo` among them.

A build that is not on the channel, the artifact `keel-<sha>-x86_64-linux-musl.tar.zst` of the
Build workflow (`gh run download --repo GlobalArtInc/keel --name keel-x86_64-linux-musl`) or a
local `cargo build --release -p keel-bin`, is installed with `--binary` from a copy of the
`deploy/` directory:

```
scp -r deploy/ root@host:/root/keel-deploy
scp keel-<sha>-x86_64-linux-musl.tar.zst keel-<sha>-x86_64-linux-musl.tar.zst.sha256 root@host:/root/
ssh root@host /root/keel-deploy/install.sh --product demo --binary /root/keel-<sha>-x86_64-linux-musl.tar.zst --yes
```

The unit files, the policy template and `config-sample.yaml` come from the archive when it
carries them and from the `deploy/` directory next to the script otherwise, which is why the
whole directory is copied; a release archive carries all of them under `deploy/`.

## Installing a node

The panel shows the command when it invites a node:

```
curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --node --product containers --version <version of the panel> --panel panel.example.net:1501 --ca sha256:<64 hex digits>
```

The server has to be a clean Debian 13, x86_64, no container. `--product` may be left out; of the
products `containers` alone works on a node, and another one is refused. `--listen` is refused: a node
opens no port, it calls the panel. The confirmation and the one-time key are asked on `/dev/tty`,
since the script itself comes through the standard input; `--yes` and `--key-file <file>` take their
place where there is no terminal. The key is never an argument.

1. Checks the server, then fetches the release and verifies it exactly as for a panel.
2. `keel agent check --stage bare` of the fetched binary, with every `--product`. Until here nothing is
   on the server but missing packages (`curl`, `openssl`, `zstd`), and a refusal removes `/opt/keel`.
3. `/opt/keel/versions/<version>/` with the same links as for a panel, `/etc/keel` (`0700 root:root`),
   the system user and group `keel` without a home and a shell.
4. `/etc/keel/agent.yaml` (`0600 root:root`) with the allotted `uid_range` and nothing else, no
   `services`, `file_roots` or `exec_allow`; a product writes its own section. The binary reads it back
   with `keel agent check --stage start`.
5. `keel-privileged.service`, started, with the drop-in `keel-privileged.service.d/keel-node.conf`
   (`OOMScoreAdjust=-900`), and `keel-link.service`, still off.
6. The step of each product: `keel containers setup` for `containers`, without questions. It takes
   Podman when the server has no engine or both, and does not let the panel create containers in a
   Docker without separate user numbers; run it again by hand to answer otherwise.
7. `keel agent enroll`, which shows the fingerprint of the key of this server, waits for the approval in
   the panel and turns `keel-link.service` on.

There is no Postgres, no `config.yaml`, no `/var/lib/keel`, no `keel.service` and no `keel-update.*`
on a node. A server that has `config.yaml` or `/var/lib/keel` is refused, and so is one with an
`agent.yaml` of an earlier installation, which may grant more, or with an account `keel` that is not a
system one or has a shell to log in with.

An attempt that fails from step 3 on stays, the installer names what is there, and the same command goes
on from it: the empty file `/opt/keel/node` tells such an attempt from the installation of a panel. It goes
on with the version it began with; another `--version` is refused.

### Updating a node

Update the panel first, a node is never newer than its panel. Then run the same command on the node with
the new `--version`. The key is not asked for, and `--panel` and `--ca` have to be those of
`/etc/keel/node.yaml`. The version the node has changes nothing; an older one is refused.

1. Fetches the release and verifies it as an installation does, and refuses it when the version of the
   node is below its `min_upgrade_from`.
2. `keel agent check --stage start` of the new binary. Until here the node is as it was.
3. Records the update in `/opt/keel/node-update`, points `bin/previous` and `bin/current` at the two
   versions, refreshes the units that are on the node and restarts `keel-privileged.service` and
   `keel-link.service`.
4. Waits up to 30 seconds until both are active and the agent answers `keel agent status`.
5. Removes the record and runs `keel privileged update prune` of the new version, which leaves three
   versions in `/opt/keel/versions/` by the same rule as on a panel: the current one, the previous one
   and the newest of the others. When it fails, the installer warns and the update still counts as done.
   A return to the version before and a command that changes nothing remove nothing.

When the new version does not start, the node returns to the version before and the command fails with
the reason. It returns only when the binary of that version is there and both manifests are signed by the
release key and carry the same `contract`; otherwise the new version stays the current one and the
installer says why. A version from `--binary` has no signed manifest, so there is no return from it. An
update that was cut off goes on when the same command is run again; another `--version` waits for it.

`node.yaml`, `agent.yaml` and the key of the node are never touched, which is why the update does not run
`keel containers setup`: it writes the policy and may ask questions. The units it installed are refreshed
from the release. Run it by hand when the notes of a release ask for it.

## What the installer does, in order

1. Refuses a container (`systemd-detect-virt --container`, `/.dockerenv`, `/proc/1/cgroup`),
   a host with `/opt/keel` or `/var/lib/keel`, a host without `apt-get`, a host whose running
   init is not systemd, and, without `--binary`, a host that is not `x86_64`.
2. Fetches the release manifest, `stable/manifest.json` (or `beta/`, or
   `versions/<ver>/manifest.json` with `--version`), and verifies its Ed25519 signature with
   the embedded key before anything is unpacked: the envelope's `payload` and `signature` are
   decoded, the key is wrapped into an SPKI document, and `openssl pkeyutl -verify -rawin`
   checks the signature over the payload bytes, exactly what `keel-release verify` checks.
   A manifest that does not verify ends the installer with nothing unpacked. A head, that is
   the manifest read without `--version`, must also carry an `expires_at`, whole seconds since
   the Unix epoch inside the signed payload, that lies after `date +%s`; otherwise the installer
   stops, again with nothing unpacked, and prints either `carries no usable expires_at` or `expired at
   <instant>` followed by the advice to try again later, when the channel has been refreshed, or
   to use another channel (`--channel`, `--channel-url`) or a version of it (`--version`, whose
   manifest never expires). The verified
   payload names the version and the sha256 of the archive; the installer downloads
   `versions/<ver>/keel-<ver>-x86_64-linux-musl.tar.zst`, checks it against that sha256 with
   `sha256sum`, unpacks the whole archive under `/opt/keel/staging`, requires `keel` at its
   root, runs `keel --version` and refuses a binary whose version differs from the manifest.
   The signed manifest is kept beside the installed version as
   `/opt/keel/versions/<ver>/manifest.json`, where the update path keeps it too. With
   `--binary` the file or URL is taken as it is, the `.sha256` next to it verified when present.
   With `vm` among the products the binary is then asked whether it carries `vm` and takes the storages
   and the bridges, and the installer stops here when it does not.
3. Installs `postgresql` from the distribution when no server answers on
   `/run/postgresql`, enables and starts it, and waits for its socket; an existing server is
   used as it is and the version must be 15 or newer. A pre-existing cluster that is down is
   reported, not started.
4. Creates the Postgres role `keel` (login, no password) and the database `keel` owned by it
   when they are absent. Nothing else on the server is touched.
5. Creates the system user and group `keel`, home `/var/lib/keel`, shell `nologin`, allots the
   uid range the host agent may manage, and checks that peer authentication over the unix
   socket admits the user. The range is the first block of 65536 uids from 100000 upwards that
   no account of `getent passwd` and no line of `/etc/subuid` or `/etc/subgid` touches; it
   stays above the range `useradd` allots to ordinary users, so nothing the operator creates by
   hand lands in it.
6. Moves the unpacked release to `/opt/keel/versions/<version>/`, places `config-sample.yaml`
   there from `deploy/` when the release does not carry it, and lays out the symlink
   `/opt/keel/bin/current`, the convenience symlink `/usr/local/bin/keel` (an absent or dangling
   name is taken, an existing symlink is repointed, anything else is left alone and reported),
   `/etc/keel` (`0750 root:keel`) with `config.yaml` (`0640`) and `templates/`, and
   `/var/lib/keel` (`0700 keel:keel`) with `tls/`, `backups/`, `plugins/` and `tasks/`.
   `/run/keel` is created by the unit's `RuntimeDirectory=` at every start.
7. Writes `/etc/keel/config.yaml` with the keys that differ from the kernel's defaults only:
   `listen` when the address is not `127.0.0.1:1500`, so also without `--listen`, and
   `database` when the server's socket is not on port 5432, both as quoted scalars so that a
   bracketed IPv6 address stays an address. With `--listen 127.0.0.1:1500` and Postgres on port
   5432 the file is empty, which the kernel treats as absent.
8. Writes the host agent policy `/etc/keel/agent.yaml` (`0640 root:keel`) from the release's
   `deploy/agent.yaml`, the one file of the design with the shared keys and a section per
   first-party product (`bill`, `dns`, `panel`), with the allotted range written under
   `policy.uid_range` as `{ from: <first>, to: <last> }`. An `agent.yaml` left by an earlier
   installation is kept as it is and the installer says so, since the operator may have edited
   it; the allotted range is then not written. With `panel` among the products the installer
   then installs, configures and starts the daemons of the panel (see "Running KeelPanel"). With
   `vm` it runs `keel vm setup` with the storages and the bridges it was given (see "A server for
   machines"), after the other products; that step needs neither Postgres nor a running panel, and when it
   stops, the installation goes on without machines.
9. Installs the four units from `/opt/keel/versions/<version>/deploy/systemd/`, placed there
   from `deploy/systemd/` when the release does not carry them: `keel.service` (the kernel,
   user `keel`, `Type=notify` with `WatchdogSec=60`), `keel-privileged.service` (the one root
   code path, `keel privileged --socket /run/keel/agent.sock --policy /etc/keel/agent.yaml`),
   `keel-update.path` (watches `/var/lib/keel/update.request`) and `keel-update.service` (the
   root oneshot `keel privileged update --from-request` the path unit starts). The first three
   are enabled; the oneshot has no install section and runs only when the path unit fires.
   `keel-link.service`, the link of a node to its panel, is copied as well when the release has it
   and stays off: `keel agent enroll` enables it on a server that becomes a node.
10. As user `keel`: `keel migrate`, `keel product enable <id>` for each product, `keel migrate`
    again so that the products' migrations are applied before the first start.
11. Starts `keel-privileged.service` and `keel-update.path`, then `keel.service`, which
    `systemctl start` holds until the kernel reports `READY=1` over the notify socket, after its
    migrations and the moment its port answers; the installer then checks `GET /readyz` over
    https with `--cacert /var/lib/keel/tls/cert.pem`, the certificate the binary generates at
    its first start (`KEEL_INSTALL_READY_TIMEOUT` changes the limit of that check). A unit
    that stops or a timeout prints the tail of the journal.
12. Writes the channel of the installation into the setting `update.channel` over the control
    socket, as the user `keel`, unless it is `stable`, the default of the setting. With `--channel`
    it is that channel. Without it `--binary` and `--version` with a pre-release, a version with a
    `-` such as `0.8.0-rc.1`, give `beta`. A value already stored, in a database kept from an
    earlier installation, stays as it is. A failure is a warning with the command to run by hand
    and does not undo the installation.
13. Prints what was installed, the channel of the updates, the https address, the certificate path
    and its SHA-256
    fingerprint read from the journal (through `openssl` when the journal has none), the setup
    link and the commands to check the service. When `listen` is `0.0.0.0` or `::` the printed
    address is the first interface address; the report says that the panel is open on every
    address and how to close it, lists the names the certificate carries — the host name,
    `localhost` and the loopback addresses — and warns that a browser reaching the host by
    another address gets a name warning too. When `listen` is a loopback address the report
    prints the `ssh -L` command that reaches it from another machine. With `vm` it names what
    the server still lacks for machines, and ends with the reason and the command to run when
    `keel vm setup` stopped.

The first administrator is created in the browser, not by the installer. A start of the kernel
that finds no administrator issues a one-time key and logs the setup link
`https://<host>:<port>/setup?key=kok_…` (`journalctl -u keel -o cat | grep setup` shows it);
the installer reads the key from the journal and prints the link with the address it printed
for the panel. The page behind the link asks for a login and a password and calls
`keel.setup.admin`, a guest-level function that exists only while the installation has no
administrator: it creates the administrator in the root account, stores the password through
the `auth` module under the password policy, and signs the new administrator in. The key dies
with its use and with the process: once an administrator exists the function answers
`not_found` like an unknown function, and a restart before the link is used logs a new link.
The scripts under `hack/` still create their administrators over the control socket, which
stays the operator's way too:

```
runuser -u keel -- keel ctl keel.principal.create login=<login> level=admin account=00000000000000000000000000
runuser -u keel -- keel ctl auth.password.set principal=<id> password=<password>
```

On a failure after the host was changed the units are stopped, disabled and removed and
`/opt/keel` is deleted; `/etc/keel`, `/var/lib/keel`, the unix user and the database are left in
place and `uninstall.sh --purge` clears them before another attempt. Steps 3 to 5 are
idempotent, so a partially prepared host can be purged and installed again. With `--product panel`
the packages and the configuration of its daemons stay in place as well, and a new attempt
prepares them again. The same goes for what `keel vm setup` did with `--product vm`.

## What runs, and as whom

| Unit | User | What it runs |
|---|---|---|
| `keel.service` | `keel` | `keel serve`: the kernel, the TLS listener, the control socket `/run/keel/core.sock` and the modules |
| `keel-privileged.service` | root | `keel privileged --socket /run/keel/agent.sock --policy /etc/keel/agent.yaml`: the one root code path, serving the update policy and the host agent |
| `keel-update.path` | root | watches `/var/lib/keel/update.request` and starts the oneshot below |
| `keel-update.service` | root | `keel privileged update --from-request`, the root half of an update |
| `keel-link.service` | `keel` | `keel link`, on a node of a cluster alone: the link to its panel; off until `keel agent enroll` |
| `keel-mail-filter.service` | `keel-mail-filter` | rspamd with the configuration of keel: the signer of the mail the programs of the server send; off until `keel panel setup mail` |
| `keel-webmail.service` | `keel-webmail` | `keel panel webmail`: shows the mailboxes of the server in the browser, behind `/webmail` of the panel; has no network; off until `keel panel setup mail` |
| `keel-webmail-submit.socket`, `keel-webmail-submit.service` | `postfix` | `systemd-socket-proxyd`: passes the letters of `keel-webmail` on to postfix; written by `keel panel setup mail` |
| `keel-vm-guests.service` | root | nothing while the server is up; when it goes down, `keel vm shutdown`, which asks the guests of KeelVM to shut down; off until `keel vm setup` |

After the installer exits, `keel privileged` is the only process of keel running as root, which
`ps -eo user,comm | grep keel` shows.

`keel.service` is `Type=notify` with `NotifyAccess=main` and `WatchdogSec=60`: `keel serve`
writes the notify socket named by `NOTIFY_SOCKET` directly, no library between, `READY=1` once
the migrations ran and the port answers, `WATCHDOG=1` every half of `WATCHDOG_USEC` while it
runs, and `STOPPING=1` when it starts to drain; a kernel that stops answering is restarted by the
service manager after 60 s. `TimeoutStartSec=300` gives the migrations of a large installation
time to run before the first `READY=1`. An abstract notify socket (a name starting with `@`) is
logged and not written; the service manager uses a path. `RestartForceExitStatus=75` and
`SuccessExitStatus=75` make the exit status 75, the restart a product switch requests, a restart
the journal does not count as a failure. `MemoryMax=50%` is the hardening value the design leaves
to the unit: half of the host's physical memory, so that a leaking kernel is stopped before it
starves Postgres and the operating system, and the same unit fits every host size. An operator
who needs another limit sets it in a drop-in, `systemctl edit keel`, which an update does not
overwrite.

## The host agent

`keel-privileged.service` serves the host policy of `/etc/keel/agent.yaml` on
`/run/keel/agent.sock`. The socket admits two uids, checked by peer credentials: the account `keel`
(`--user` names another account for a rehearsal), and root, which may only read and call the
operations kept for the console of the host; any other is turned away. Root connects with
`keel agent`, which needs neither the panel nor the database: `keel agent status` tells whether the
agent answers and which versions are installed, and `keel agent --help` lists the commands the
products bring. Every operation of the catalogue is one line in `journalctl -u keel-privileged` with
the actor, the request id, the caller and the outcome, and a request outside the policy is refused
with `host.error.policy` and appears there too. A
`host.user.delete` that had to end processes adds one more line with the outcome
`processes_stopped`, the same actor and request id, the user, its uid and the number of processes
sent SIGTERM and SIGKILL, summed over the rounds, and the number of rounds:

- `host.user.*` and `host.group.*` inside `uid_range`, under the product's `user_prefix`;
  `host.user.delete` first ends the processes of the user (SIGTERM, then SIGKILL after 3 seconds,
  re-sent for 2 more seconds to whatever is still there) and then runs `userdel`; when `userdel`
  still finds the user busy (a worker respawned in between) the processes are ended again and
  `userdel` retried after 200 ms, up to five rounds in all, and the deletion ends in
  `host.error.exec_failed` if processes survive or the fifth round fails;
  `host.user.modify` sets the login shell, `/usr/sbin/nologin` or one listed in `/etc/shells`,
  and locks or unlocks the account through `usermod`, a lock also expiring the account so that
  no key opens it either; an
  account whose primary group lies outside the range is refused, and a program run as one of
  these accounts (`keel agent-exec`, a re-exec of the binary) starts with a cleared environment,
  the fixed `PATH`, `LC_ALL=C`, the account's `HOME`, `USER` and `LOGNAME`, in `/`;
- `host.fs.*` and `host.template.apply` under `file_roots`, addressed by a root key and a name
  with the product's `drop_in_prefix`, written through a temporary file and a rename, never
  following a symbolic link, never setuid, never writable by every account, and read up to
  8 MiB;
- `host.service.*` for the units listed in `services`, through `systemctl` as a process; an
  entry may carry one `*` standing for a version of digits and dots, so `php*-fpm` admits
  `php8.4-fpm` and nothing else, and the list shows the installed units such an entry matches;
- `host.pkg.*` over `apt-get`, `apt-cache` and `dpkg-query`, with each name taken as that package
  and never as a pattern or a trailing `+` or `-` action, and only for the packages listed under
  `packages.allow`: a request naming another package is refused with `host.error.policy` before
  any tool runs, and a policy without the section allows no package;
- `host.software.*` over a catalogue built into the agent, today the modules of PHP, MariaDB, the
  PostgreSQL server for clients and containers, which `keel containers setup` prepares: the agent writes
  a job into `/var/lib/keel-software`, a directory of root with mode `0700`, and starts the transient
  unit `keel-software` that installs or removes the packages and outlives a restart of the panel;
- `host.cron.*` writing the product's drop-ins under `/etc/cron.d`, whose jobs run an entry of
  `exec_allow` as `keel` or as the product's own users;
- `host.quota.*` over `setquota` and `repquota`, answering `host.error.unavailable` on a host
  without them;
- `host.exec` for the entries of `exec_allow`, a binary name run without arguments or `name:
  [binary, arguments…]` run with exactly those; given a `dest`, the output goes into that file of
  a root instead of the answer, created afresh with mode 0600 and owned by the kernel's user.

The agent also executes the operations and renders the configuration templates the compiled
products contribute. A template is read from `/etc/keel/templates/<id>` when the operator put one
there and from the binary otherwise, rendered, swapped into place, checked with the named check
of `checks` with the file in place, reloaded, and rolled back when the check or the reload fails,
so a broken template never reaches the running service. A product operation runs only for a
product whose section of `agent.yaml` grants its policy class under `classes`, as in
`demo: { drop_in_prefix: keel-demo-, classes: { note: { root: notes } } }`; its journal line
carries `class=`.

The kernel reaches the agent through the `host` module, which a product loads by naming it: `dns`
does, `demo` does not. Its section of `config.yaml` is `host: { socket, timeout_seconds }`, by
default `/run/keel/agent.sock` and 60 seconds; the kernel connects only when a module calls, and
an agent error reaches the form as its key (`host.error.*`) with the tool's output as the detail.
While no enabled product loads `host`, `keel doctor` reports the agent as not in use.

Every process an operation runs has a time limit, so a tool that never exits cannot hold the
lock all changes of the host take; a plugin the agent spawns is a long-lived service by design, not a
process of an operation, and has no limit. A job, the service `keel-job-<product>-<id>` that carries work
longer than an operation, has the limits of its own it was started with. When the limit passes, the process and its process group are killed, the
lock is released, the operation answers `host.error.timeout` and its journal line carries that
outcome. The limits are the `timeouts` section: `default_seconds`, 120 when the section is
missing, and `tools`, a map from a tool to its own seconds. A tool is named as the policy names it:
a check such as `nginx.test`, an entry of `exec_allow` such as `certbot`, or one of the tools the
agent runs, `systemctl`, `getent`, `useradd`, `userdel`, `groupadd`, `groupdel`, `usermod`,
`apt_get`, `dpkg_query`, `apt_cache`, `setquota`, `repquota`, `kill`, `keel`, `systemd_run` and
`journalctl`; a name the policy does not know, a limit of zero and one over 86400 seconds are refused when the policy is read. The
limit holds for each process, so an operation that runs several may take their sum. `answer_seconds`
of the same section bounds the answer of an operation, the wait for the lock included, by default the
longest limit of a process plus 60 seconds, and 24 hours 30 minutes for a copy of a database or of a
site: past it a call that did not start answers `host.error.busy`, and one that did answers
`host.error.timeout`, goes on under its lock and leaves a second journal line,
`outcome=returned_late`, when it returns. The release ships:

| Tool | Seconds | Used by |
|---|---|---|
| `apt_get` | 1800 | `host.pkg.install`, `host.pkg.remove`, `host.pkg.refresh`, and the job of `host.software.*`, which takes at least 1800 seconds |
| `certbot` | 600 | `host.exec` of the entry `certbot` |
| `keel` | 600 | `host.home.*`, the helper that lists, reads and writes a hosting user's files for the file manager |
| `mariadb` | 3600 | the statements and the `import` of `mariadb.exec` |
| `mariadb-dump` | 3600 | the `dump` statement of `mariadb.exec`; the whole of `host.postgres.dump` and `host.postgres.import`, where a small database gets less; packing and unpacking the archive of a site |
| `mail.archive` | 3600 | `host.exec` of the entry `mail.archive`, the archive of the maildirs |
| every other tool, check and entry | 120 | `default_seconds` |

The kernel's own `host.timeout_seconds` (60 by default, at most 3600) also bounds how long a
caller waits for an answer, whatever the limit of a tool in this table. The dumps and imports of
databases and the packing and unpacking of site archives are the exception: the caller waits until
the agent answers, so `mariadb` and `mariadb-dump` are the limits to raise for them.

A tool whose output, stdout and stderr together, exceeds 16 MiB, the frame limit of the client, is
killed and answers `host.error.io`. A tool that exits while a descendant still holds its output
pipes returns what it wrote after a grace of 2 seconds and the agent logs a warning; the
descendant itself is left running.

A host installed earlier keeps its own `/etc/keel/agent.yaml`, which an update never touches: add
the `timeouts` and `packages` sections of the shipped `deploy/agent.yaml` by hand, otherwise
`host.pkg.*` refuses every package and every tool is cut at 120 seconds. A process killed at its
limit can leave work half-applied: a killed `apt-get` may need `dpkg --configure -a`, and a killed
`mariadb` import leaves the part of the dump it had loaded.

`agent.yaml` is the operator's file: the installer writes it from the release's `deploy/agent.yaml` with
the allotted `uid_range`, keeps an existing one, and an update never touches it. Its shared keys are
`uid_range`, `file_roots`, `services`, `checks`, `exec_allow`, `timeouts`, `packages` and `software`;
under `products`, one section per product id carries `user_prefix`, `drop_in_prefix` and `classes`.
`packages: { allow: [...] }` lists the packages `host.pkg.*` may install, remove or read, and the
release lists exactly those `install.sh` installs: `curl`, `ca-certificates`, `openssl`, `zstd`,
`postgresql`, `bind9`, `bind9-utils`, `bind9-dnsutils`, the packages of `panel` named below and
`rspamd`, which `keel panel setup mail` installs.
`software: { allow: [...], deny: [...] }` lists the programs `host.software.*` may change. `allow`
allows what it names, and the shipped list, untouched and beside an empty `deny`, allows the whole
catalogue, `guard` and `ssh` with it, which it does not name: taking `containers` out of it forbids that
program and these two, unless they are added. A file of an earlier release has no `deny`, and there the
untouched `allow` of eight programs still allows the whole catalogue. A file without `allow` allows all
of them while its `packages` are a list a release shipped, and otherwise only those whose packages it
names. `deny` is stronger than both, in every file: with `software: { deny: [containers] }`, or `deny:
[containers]` beside `allow`, nobody installs Podman from the panel. An agent of an earlier release does
not read a file with `deny` or with `containers`, `guard` or `ssh` in `allow`, so take them out before going back to one;
an agent before 0.8.0 does not read the key `software` at all. The file has no secret and travels
verbatim in the support bundle.

## Running KeelDNS

`--product dns` installs the bundle and brings bind: `bind9`, `bind9-utils` and `bind9-dnsutils`
from the distribution, the directories `/etc/bind/zones` and `/etc/bind/keel`, an empty index
`keel-dns-zones.conf` when there is none and the include line in `/etc/bind/named.conf.local` when
it is not there yet. It then lets `named-checkconf -z`, the check `named.check` of `agent.yaml`,
pass and enables and starts `named`. An existing bind configuration is kept: nothing but the include
line is appended, and a check that fails after the line was added by this run takes the line back
and stops the installation with the tool's output. `uninstall.sh` leaves bind, its packages and the
zone files in place, as it leaves the daemons of `panel`. The defaults of the `dns` section of
`config.yaml` follow the Debian layout of bind:

| Key | Default | Meaning |
|---|---|---|
| `zones_dir` | `/etc/bind/zones` | where the zone files `keel-dns-<zone>.zone` are written; the `zones` root of `file_roots` |
| `include_dir` | `/etc/bind/keel` | where `keel-dns-zones.conf`, the index of the zones, is written; the `named` root of `file_roots` |
| `nameserver` | `localhost` | the primary name server of the SOA and NS records |
| `hostmaster` | `hostmaster.localhost` | the mailbox of the SOA record |

The installer does not move bind off a port another service holds: where `named` cannot start,
for example next to another DNS server such as unbound or dnsmasq on port 53, the installation
stops with the message of `systemctl` and a hint to read `journalctl -u named` and to look for
the holder of the port. Turning `dns` on later in Installation, Products
installs and prepares bind; the command `keel product enable dns` installs nothing, so before it
prepare bind with `keel dns setup`, run as root (see "Create the first zone" in
[docs/operator/README.md](../docs/operator/README.md)).

A zone is then created on the Zones screen, over the control socket or with an API token; its
file is rendered after the transaction commits, checked, and bind reloaded:

```
runuser -u keel -- keel ctl dns.zone.create --as <login> name=example.test
runuser -u keel -- keel ctl dns.zone.list --as <login> --out table
dig @127.0.0.1 example.test SOA
```

A zone whose check fails turns to `error` with the tool's output, raises the problem
`dns.zone.failed`, and leaves the previous file and the running bind as they were.

## Running KeelPanel

`--product panel` installs the bundle and the daemons it drives. Before the units of keel are
installed, the installer answers the mailer question of postfix with `Internet Site`, installs
`nginx php-fpm php-curl php-gd php-intl php-mbstring php-mysql php-xml php-zip mariadb-server
mariadb-client postfix dovecot-core dovecot-imapd dovecot-lmtpd vsftpd libpam-pwdfile` from the
distribution in one `apt-get install`, and prepares what the
roots of `file_roots` in `/etc/keel/agent.yaml` need: `/var/www`, `/var/lib/keel-panel-acme`,
`/var/lib/keel-panel-dumps` and `/var/lib/keel-panel-backups` for root, `/etc/ssl/keel` for root
alone and `/var/lib/keel-panel-transfer` for `keel` alone. The kernel unit is sandboxed with
`ProtectSystem=strict` and writes only `/var/lib/keel` and `/run/keel`, while the kernel itself
stages every upload and download in the transfer root; so the installer also writes the drop-in
`/etc/systemd/system/keel.service.d/keel-panel.conf`, which adds that root to `ReadWritePaths`,
and systemd reads it with the `daemon-reload` that precedes the first start of `keel.service`. It
points postfix and dovecot at the
mailboxes and vsftpd at the FTP accounts as described below, checks each configuration with the
check the policy names for it, then enables and restarts `nginx`, `mariadb`, `postfix`,
`dovecot`, `vsftpd` and every `php*-fpm` unit and stops if one of them is not running. The
dovecot drop-in is written for dovecot 2.4, the one of Debian 13. Last it runs `keel panel setup mail` of
the release, which installs `rspamd` and wires the signer of the mail the programs of this server send
into postfix (see "Setups of products" in [docs/design/09-operations.md](../docs/design/09-operations.md)).
Where postfix hands that mail to a filter of the server already, the command wires nothing and says so, and
keel does not sign that mail; once the filter is gone, `keel panel setup mail` wires the signer. When the
command refuses, the installation goes on: the mail is received, mail programs may be unable to send, what
the server sends is unsigned, and the report says so. On a server an earlier release
prepared the row Mail of the components turns unfinished after an update, and its button does the same.
The command also turns on `keel-webmail.service`, with which the owner of a mailbox reads it and writes in the browser
under `/webmail` of the address of the panel ("The mailboxes in the browser" in the same document).
`hack/panel-vm.sh install`
runs the installer on a clean machine and checks every package, unit and root, and that
`systemctl show keel -p ReadWritePaths` names the transfer root. Turning `panel` on later in
Installation, Products installs and prepares nginx and PHP; the command `keel product enable panel`
installs none of this. The web, the mail and the FTP server are
then prepared by `keel panel setup web`, `mail` and `ftp`, run as root (see "Install KeelPanel" in
[docs/operator/README.md](../docs/operator/README.md)). The installer does not run `keel panel setup ssh`, which
closes SSH to the accounts of the sites except by the keys of keel
([09-operations.md](../docs/design/09-operations.md)); a build with the feature `access` carries it, and no
release does yet.

An operator who enables `panel` that way, with `keel product enable panel`, prepares with
`keel panel setup web`, or by hand, as root and before the restart that command performs, the one
root the kernel writes itself and the drop-in that lets the sandboxed unit write it; without them every upload and download of the file
manager fails with `hosting.file.error.transfer` and `ReadOnlyFilesystem` in the journal:

```
install -d -m 0700 -o keel -g keel /var/lib/keel-panel-transfer
install -d -m 0755 -o root -g root /etc/systemd/system/keel.service.d
printf '%s\n' '[Service]' 'ReadWritePaths=/var/lib/keel-panel-transfer' >/etc/systemd/system/keel.service.d/keel-panel.conf
chmod 0644 /etc/systemd/system/keel.service.d/keel-panel.conf
systemctl daemon-reload
```

The transfer root has to exist before the unit starts, since a missing path in `ReadWritePaths`
stops the unit at its namespace setup. The other roots of the policy are written by the host
agent as root and need no drop-in. The drop-in survives an update, which refreshes the unit
file alone, and `uninstall.sh` removes it.

A hosting user is an operating-system account inside `uid_range` named as it was typed, `alice`,
with its home `/var/www/alice` in the home root `www` of the panel section (`names: bare`,
`home_roots: [www]`, `home_group: www-data` of the shipped `deploy/agent.yaml`), owned by the
account and the group `www-data` with mode 0710, and no login shell unless shell access is
granted. Before the transaction the panel asks the agent with `host.user.check` whether the name
is free on the host and refuses an account, a reserved name or a home that is already there; an
administrator sees which, everybody else sees that the name is taken. It is created after the
transaction commits; suspending its account locks it, resuming unlocks it, and deleting the
user or its account removes the account and its home; the kernel retries the user deletion up to six
times with a pause of two seconds when the host agent reports `host.error.exec_failed`, and a home
the agent may not remove stays on the host with a warning in the journal of the kernel:

```
runuser -u keel -- keel ctl hosting.user.create --as <login> name=alice
runuser -u keel -- keel ctl hosting.user.list --as <login> --out table
getent passwd alice
```

A host whose `agent.yaml` has no `names: bare` in the `panel` section, every host installed before
the key, stays strict: the panel names a user `hp_<name>` with its home
`/var/www/keel-panel-<name>`, an FTP login `hp_<name>` and a database after its hosting user, as it
always did. The panel asks the agent at start, every hour and at the first call it needs the
answer for, so a switch needs no restart of `keel.service`. To switch an installed host, add the
three keys `names: bare`, `home_roots: [www]` and `home_group: www-data` to the `panel` section of
`/etc/keel/agent.yaml` beside `user_prefix: hp_`, which stays as the prefix of the names made
before, so that the section reads

```
    panel: { user_prefix: hp_, names: bare, home_roots: [www], home_group: www-data, account_roots: [ftp-users], classes: { mail_signing: {}, backup: { archives: backups, homes: www, maildirs: maildirs, dumps: dumps }, schedule: { memory_mb: 512, tasks: 64, run_minutes: 360, account_memory_mb: 1024, account_tasks: 100 } }, drop_in_prefix: keel-panel- }
```

and restart the privileged unit, which reads the policy at start:

```
systemctl restart keel-privileged.service
```

The users, homes, FTP logins and databases made before keep their names and paths, `hp_alice` in
`/var/www/keel-panel-alice` and `hp_alice_wp`, and keep working: the home is read from the
panel's own row, and the agent takes the databases and logins under the old prefix into its
journal once. Nothing is renamed or moved.

Going back to strict means removing `names: bare`, `home_roots` and `home_group` from the
`panel` section and restarting the privileged unit. Within the hour, or sooner when the agent
refuses a new name on policy grounds, the panel names new users `hp_<name>` again. The users,
FTP logins, databases and database users made with bare names stay on the host and keep running,
but the panel stops managing them until the key comes back, because a strict section acts only on
names under `user_prefix`. For `alice`, suspending, resuming, a change of shell, the file manager
and deletion all get `host.error.policy`. So do a grant on the database `wordpress`, a dump of
it and dropping it. Do not delete such rows in the panel while the host is strict: the row goes,
and the account or database stays on the host with an error in the journal of the kernel.

A site belongs to a hosting user: a domain with its aliases, a document root inside the user's
home (the domain unless another relative path is given) and a PHP version or none. After the
transaction commits its php-fpm pool `keel-panel-<domain>.conf` is rendered into the `pool.d` of
that PHP, the root `pools-<version>` of `file_roots`, checked with `php<version>-fpm.test` and
`php<version>-fpm` reloaded; then its server block `keel-panel-<domain>.conf` is rendered into
`/etc/nginx/conf.d`, the root `vhosts`, checked with `nginx.test` and nginx reloaded. A failed
check leaves the previous file in place and turns the site to `error` with the tool's output.
Suspending its account makes the server block answer 403, and deleting the site or its account
removes both files and reloads both services. A hosting user that still has sites cannot be
deleted:

```
runuser -u keel -- keel ctl hosting.site.create --as <login> user=<user id> domain=example.test 'php="8.4"'
runuser -u keel -- keel ctl hosting.site.list --as <login> --out table
curl -H 'Host: example.test' http://127.0.0.1/
```

The shipped policy names the pool roots and the checks of PHP 8.2, 8.3 and 8.4, the versions
Debian and Ubuntu carry; another version needs its `pools-<version>` root and its
`php<version>-fpm.test` check added to `/etc/keel/agent.yaml`, which the installer keeps across
updates. The panel does not create the document root: the hosting user fills it, and nginx needs
to search the home to serve it. The policy also names the roots and the units the later modules
of the bundle use: the certificates under `certs`, and `postfix`, `dovecot`, `mariadb` and
`vsftpd`.

Mail domains and mailboxes belong to an account. After each change the three virtual maps of
postfix (`keel-panel-domains`, `keel-panel-mailboxes`, `keel-panel-aliases`) are rendered into
`/etc/postfix/keel`, the root `mail`, with `keel-panel-senders`, which says what mailbox sends from which
address, each checked with `postfix.check`, then the `postmap` entry
of `exec_allow` rebuilds the three and postfix is reloaded; the passwd-file `keel-panel-passwd` of
dovecot, owned by `dovecot` with mode 0640 and carrying `{ARGON2ID}` hashes, is rendered into
`/etc/dovecot/keel`, the root `dovecot`, checked with `dovecot.check` and dovecot reloaded. A
mailbox's home is `/var/lib/keel-panel-mail/keel-panel-<mailbox id>`, the root `maildirs`, which
dovecot fills as the user `vmail`; the backup carries it through the `mail.archive` entry. The
installer creates the system user `vmail`, the empty maps, the empty passwd-file, the `main.cf`
keys `virtual_mailbox_domains`, `virtual_mailbox_maps`, `virtual_alias_maps` and
`virtual_transport = lmtp:unix:private/dovecot-lmtp`, and the dovecot drop-in
`/etc/dovecot/conf.d/90-keel-panel.conf` that reads the passwd-file and listens for LMTP in the
spool of postfix, and keeps the domain in the LMTP lookup, because the distribution's
`20-lmtp.conf` strips it. It lets dovecot skip PAM, which the distribution's
`auth-system.conf.ext` asks first, so that only mailboxes sign in. It also points the INBOX at the maildir root, because the
distribution's `10-mail.conf` points it at `/var/mail`.

FTP accounts belong to a site and are virtual users of vsftpd, named as typed (`hp_<name>` on a
strict host) and chrooted to
a directory under the document root of the site, given relative to that root; a directory that
leaves the site is refused. After each change the user file `keel-panel-passwd`, one `login:hash`
line per account with a SHA-512 crypt hash, is rendered into `/etc/vsftpd/keel`, the root `ftp`,
and each account gets a file named after its login in `/etc/vsftpd/keel-users`, the root
`ftp-users`, which the policy lists under `account_roots` of `panel` so that its files carry the
names of the product's accounts rather than the drop-in prefix: `guest_username` maps the session
onto the hosting user of the site and `local_root` sets the chroot. Both belong to root with mode
0600 and are checked with `vsftpd.check`, which parses `/etc/vsftpd.conf`; vsftpd reads them at
each login, so nothing is reloaded. The logins of a suspended account leave the user file, and
deleting a site or its account removes its FTP accounts. The installer keeps the distribution's
file as `/etc/vsftpd.conf.orig` and writes a `/etc/vsftpd.conf` for virtual users mapped by the
files of `/etc/vsftpd/keel-users` and authenticated by the PAM service `keel-panel-ftp` on
`pam_pwdfile` against the user file, and `hack/panel-vm.sh ftp` proves the chroot, an upload as
the hosting user, the suspension and the removal on a machine.

Site backups archive a site with its files, the databases of its hosting user and the mailboxes
of the mail domain named like the site, as a task, into `/var/lib/keel-panel-backups`, the root
`backups`, one `keel-panel-<backup id>.tar.zst` per backup owned by the `keel` user with mode 0600
so that the panel can offer it for download; the directory itself belongs to root with mode 0711.
The databases are dumped through `mariadb.exec` into `dumps` first; the agent operation
`hosting.backup.pack` of the policy class `backup` walks the document root and the maildirs by
descriptor without following a link, and `hosting.backup.unpack` puts the files back as the
hosting user and the mail as the owner of `/var/lib/keel-panel-mail`, while `mariadb.exec import`
loads each dump as an account of its database. The agent records the SHA-256 of every dump and
archive it writes in a file `.<name>.sha256` beside it, owned by root with mode 0600, which no
operation of the catalogue can name: a dump that changed after `mariadb-dump` wrote it is not packed,
an archive that changed after the pack is not unpacked, and `import` loads only a dump in `dumps`
that the unpack wrote as root with its digest intact. An archive that leaves the server
goes with a tag from
`hosting.backup.vouch`, made with the key of the agent in `/var/lib/keel-agent`, a directory of root
with mode 0700 that also holds the records of its jobs and that the agent makes when it first needs
it; an archive that comes back through the root `transfer` without that tag is unpacked as one of
another server.
The key is in no backup of the panel. The `mariadb` entry of `exec_allow` carries `--sandbox`, and
the agent adds it when an entry lacks it, so the client refuses the shell and file commands of a
dump. A schedule per site is five cron fields in UTC checked at the top of every hour by the job
`hosting.backup.scheduled`, and each finished backup keeps the newest archives of the
site, seven or the count of its schedule. Deleting a site or its account removes its archives. The
archive root is `hosting_backup.archives_dir` of `config.yaml`; `hack/panel-vm.sh backup` proves a
backup, a restore and the retention on a machine. Copies go to a storage when the rule of the backups
names one. A copy that comes back lands in `hosting.transfer_dir`, the directory of the file manager,
which has to be the root `transfer` of the agent.

Every site has at most one certificate, requested from an ACME directory over HTTP-01 or uploaded
as a PEM chain and key. The directory is the setting `hosting.certificate.directory`, Let's
Encrypt's production directory unless it names staging or a private directory by URL, with
`hosting.certificate.email` as the optional contact; a private directory's trust anchor is
`hosting_certificate.directory_ca` of `config.yaml`. The ACME account is created once per
directory and sealed in the database. An order runs as the task `hosting.certificate.issue`
after `hosting.certificate.request` or the site wizard's Let's Encrypt box: the challenge file is
placed under `/var/lib/keel-panel-acme`, the root `acme`, and served by the site's server block,
the pair lands under `/etc/ssl/keel`, the root `certs`, as `keel-panel-<id>.crt` and `.key`, and
the server block is rendered again with `listen 443 ssl`. The cron job
`hosting.certificate.renew` renews every ACME certificate thirty days before its expiry, and the
problem `hosting.certificate.expiring` is raised fourteen days before, critical once expired. The
site must resolve to this host from the internet for the challenge to pass:

```
runuser -u keel -- keel ctl settings.set key=hosting.certificate.directory 'value="https://acme-staging-v02.api.letsencrypt.org/directory"'
runuser -u keel -- keel ctl hosting.certificate.request --as <login> site=<site id>
runuser -u keel -- keel ctl hosting.certificate.list --as <login> --out table
```

`hack/panel-vm.sh ssl <domain>` proves a certificate from the staging directory on a machine whose
domain points at it, and `--production` from Let's Encrypt itself.

Databases are MariaDB databases and users per account, each owned by the hosting user named in
the field `owner` (an id or a name; the only hosting user the caller reaches is taken when the
field is left out) and named freely, `[a-z][a-z0-9_-]` up to 64 characters for a database and 32
for a database user; on a strict host the name carries its hosting user, an underscore and up to
sixteen lowercase letters or digits (`hp_alice_wp`), and an `owner` given beside it must be the
same user. They are created,
granted, locked and dropped through the agent operation `mariadb.exec` with a fixed statement set;
a password is never stored by keel. The limits `hosting.database.max` and
`hosting.database.user.max` are 10 per account. Suspending an account locks its database users,
and deleting it drops them with its databases. `hack/panel-vm.sh db` proves it against a real
MariaDB.

The file manager, under "Files" of the panel group, works in the home of a hosting user as that
user: every operation runs through `keel agent-home` under the user's uid, and uploads and
downloads pass through `/var/lib/keel-panel-transfer`, the root `transfer`, which only `keel`
may enter. The configuration editor, "Config files" under Server and for administrators only, adds
lines to a site's server block and pool: listed nginx directives without files, sockets or names,
`location` and `if` blocks two deep, and process-manager and `php_value` lines; a save is
checked with `nginx -t` or `php-fpm -t` before it is stored, and a refused check shows its
output on the field. The screen "Services" under Server lists the units of the policy's
`services` with their state, memory and start and lets an administrator start, stop, restart and
reload them; a failed unit raises `hosting.service.down`. `hack/panel-vm.sh files`,
`hack/panel-vm.sh config` and `hack/panel-vm.sh services` prove the three on a machine.

## Licenses

Keel has no editions and no license keys: every bundle the binary carries may be enabled, and
every installation has every function. There is no `keel license install` any more: an
installation script written for a keyed installation must drop that step. An
installation that held a lease before the update keeps the stored lease in `keel_kv` unread, and
rolling back to an older version brings it back into force.

## Updates

The screen "Updates" of the system group shows the running version and the head of the channel
the setting `update.channel` names (`stable` or `beta`), read from the `update.channel_url` key of
`config.yaml` (default `https://dl.globalart.hu/keel/`, read over https alone: with a plain
`http://` address the update functions answer `update.error.channel_insecure` and the rest of the
service runs on, unless `update.insecure_rehearsal_channel: true` stands beside it, which is for a
rehearsal channel only); a daily job raises the problem
`update.available`. Its button, or the command below, runs `update.apply` as a task: it drains the
task queue, takes the pre-update dump with `COPY … TO STDOUT` into
`/var/lib/keel/backups/pre-update-<version>-<instant>/`, one file per table, and writes
`update.request`; the task ends `done` and the root unit takes over:

```
keel update check
keel update apply --wait
keel update rollback
```

### The update channel

`install.sh` writes the channel it installed from into the setting `update.channel`; updates never
change it. The screen "Updates" shows it as "Channel". To change it on a screen, open
Settings, General, Parameters, find `update.channel` and press "Change". By command:

```
runuser -u keel -- keel ctl settings.get key=update.channel --out table
runuser -u keel -- keel ctl settings.set key=update.channel value=beta
```

The value is `stable` or `beta`. When the newest version of the channel is older than the running
one, as after a move from `beta` to `stable`, there is nothing to install: the screen says that the
channel is older, `update.apply` answers `update.error.ahead` (`update.error.ahead_beta` on the
channel `beta`), and the installation stays on its version until the channel passes it.

### What an update leaves behind

A finished dump removes the others: the newest dump of the version just updated from stays, and the
newest one of each of the two highest of the other versions. The log of the task names what was
removed, and the path in the log of an old task may name a dump that is gone. The archives of
`keel backup` are never removed.

`keel-update.service` reads the version, the channel and the requesting principal from the request
and nothing else, reads the head of the channel and refuses it, with nothing downloaded or
changed, when its signature fails or it is expired or carries no `expires_at` (the unit's
journal says `expired at <instant>` or `carries no expires_at`), downloads
`versions/<ver>/manifest.json` and the archive, verifies the Ed25519
signature of the manifest against the release key compiled into the binary, the archive's sha256
against the manifest and the version against `min_upgrade_from` of the channel head, unpacks into
`/opt/keel/versions/<ver>/`, switches `bin/current` and keeps the version it left as
`bin/previous`, refreshes the unit files from the release's `deploy/systemd/` and restarts
`keel-privileged.service` and `keel.service`. The new binary migrates before its port opens.

After the restart three versions stay in `/opt/keel/versions/`: the current one, the previous one
and the newest of the others; the older directories are removed, and the unit's journal names them.
The version `bin/previous` points at is always kept, so the rollback below has its files. Older
versions do not stay on the host, and an update never returns to a version older than the previous
one.

`update.rollback`, its button and `keel update rollback` write the same request for the version
the installation was updated from, within the same `contract`; the root side installs a lower
version only when `bin/previous` points at it. Across a contract, the rollback is the operator's,
with the backup taken before the update:

```
/opt/keel/bin/current privileged update rollback --restore /var/lib/keel/backups/<archive>.tar.zst
runuser -u keel -- keel restore /var/lib/keel/backups/<archive>.tar.zst --with-secret-key
systemctl start keel
```

`--restore` stops `keel.service` instead of restarting it and prints the restore the operator
runs next.

The heads of the two channels expire. `hack/release.py` signs every head with an `expires_at` 30
days ahead (`--expires-days`, 1 to 365) and the workflow `refresh-channel.yml` signs the current
heads again every Monday at 04:17 UTC, and on demand from the Actions tab, with
`hack/release.py --refresh stable` and `--refresh beta`: it reads the head from the raw repository
with the deploy account, a missing `beta` head is reported and skipped, a missing `stable` head
fails the step, and the `beta` step runs even when the `stable` one failed. A channel nobody has
published on is not refreshed at all: the first step lists the tags `keel-v*` of the repository
(`git ls-remote --tags origin`), a tag with a pre-release suffix means the `beta` channel is
published and a tag without one the `stable` channel, as `hack/release.py` decides, the refresh
steps of the other channel are skipped with one line saying why, and with no published channel the
workflow does not build `keel-release`. After the first release of a channel its missing head is a
failure again. `keel-release` is built
in a step without secrets; the key and the deploy account are the repository secrets
`KEEL_RELEASE_KEY` and `KEEL_RELEASE_ASTRUM_PASSWORD` of the release workflow, handed only to the
two refresh steps. The workflow and `release.yml` share the concurrency group `release-channel`,
so a release and a refresh never run at once (GitHub keeps one waiting run per group: a run that
is replaced while it waits is started again from the Actions tab). The account may publish to `npm-hosted` as
well: the job `publish` of `publish-npm.yml` receives its password and never the key. An installation that meets an
expired head keeps running the version it runs: `keel update check` and the screen "Updates"
answer `update.error.head_expired` (`update.error.head_no_expiry` for a head without the field),
no update is offered or applied until the channel is refreshed, and nothing else changes. A
rollback to `bin/previous` does not need a fresh head (it still needs the channel to answer;
`keel privileged update rollback` needs neither). The same refresh is run by hand when the
workflow cannot run:

```
KEEL_RELEASE_KEY="$(cat release.key)" KEEL_RELEASE_ASTRUM_PASSWORD=… python3 hack/release.py --refresh stable
```

Two operational notes. Heads published before the release that introduces `expires_at` carry no
expiry and the new clients refuse them: after that release every head it did not touch, typically
`beta` when the release is a stable one, must be refreshed once with `workflow_dispatch` of
`refresh-channel.yml`. And GitHub disables the scheduled workflows of a public repository after 60
days without activity in it: the heads then stop being refreshed, and each expires at most 30 days
after its last refresh, so a repository that may go quiet needs the refresh run by hand.

A channel is read over https alone. A plain `http://` address, in `install.sh --channel-url`, in
`update.channel_url` or in `keel privileged update --channel-url`, is refused unless it is named a
rehearsal: `--insecure-rehearsal-channel` of the installer and of `keel privileged update`,
`update.insecure_rehearsal_channel: true` in `config.yaml`. Outside a rehearsal a redirect that
leaves https or changes the host is not followed. A head that has expired is refused; that is the
whole defence against a replayed head, and within its window an old signed head is still accepted.
The root side takes the version to install from the request and checks it against its own signed
manifest, without binding it to the version the verified head names. The signature protects what
is installed over plain http as well.

## Doctor and the support bundle

`keel doctor`, run as root or as the user `keel`, checks the installation end to end and prints one line
per check with `ok`, `warn` or `fail`, exit 1 when a check fails: the data, configuration and
install directories with their owners and modes, `secret.key`, the TLS pair and its expiry, the
units with their users through `systemctl`, the database (server version, socket, role rights),
the migration ledgers against the binary, the host agent,
free space, that every enabled product is carried by the binary, the orphaned modules and the
accounts left in `deleting`. The same checks are the screen "Health" under the system group
(`keel.doctor.run`), with the design's paths; the CLI takes `--opt`, `--unit-dir`, `--systemctl`
and `--agent-socket` for a rehearsal in another tree. `keel support-bundle [--out <path>]` writes
`<data_dir>/support/keel-support-<version>-<instant>.tar.zst` with `config.yaml` redacted (the
database password, every `secret` field of a module section, and the password-like keys of a
section no loaded module claims), `agent.yaml`, the last 10 000 log entries of the running service
(`keel.logs.tail` over the control socket), the migration ledgers, the tail of the audit table,
the open problems, the `/readyz` answer (the kernel exposes no metrics yet) and the doctor report.
Whatever the member, every session (`ks_`), API token (`kat_`), one-time login key (`kok_`),
peer token (`kpt_`) and assistant token (`kmt_`) found in its text is replaced by `<prefix>_<redacted>`, so the setup link in
the log ring of a fresh installation cannot be used by whoever reads the bundle.

## Configuration keys

`config-sample.yaml` lists every key the kernel reads with its default value. It is installed
next to the binary as `/opt/keel/versions/<version>/config-sample.yaml`, since it documents that
version's kernel and an update refreshes it with the release; until the release archive carries
it, the installer takes it from `deploy/`. `/etc/keel` holds nothing but the files the design
lists there. The kernel starts without the file, and an empty file is the same as no file.

| Key | Default | Meaning |
|---|---|---|
| `listen` | `127.0.0.1:1500` | address and port of the TLS listener; `install.sh` writes `0.0.0.0:1500` here unless `--listen` says otherwise; the port is provisional until the design fixes it |
| `socket` | `/run/keel/core.sock` | control socket `keel ctl` talks to; admitted for the unix user `keel` alone |
| `data_dir` | `/var/lib/keel` | `secret.key`, `instance.id` and everything the kernel stores outside the database |
| `database` | `postgres:///keel?host=/run/postgresql` | connection URL; peer authentication on the unix socket, or a TCP URL with `${KEEL_DB_PASS}` substituted from the environment |
| `tls` | `{ cert: "", key: "", acme: "" }` | `cert` and `key` name an operator's PEM pair, both or neither; empty means the pair the binary generates under `<data_dir>/tls` at first start; a non-empty `acme` fails the start, since ACME is left to a later milestone |
| `trusted_proxies` | `[]` | CIDRs of reverse proxies whose `X-Forwarded-For` and `X-Forwarded-Host` the kernel believes; a bare address stands for its `/32` or `/128`; a reverse proxy in front of the panel has to be listed, or all its visitors share the connections of one address |
| `log` | `{ level: info, format: json }` | `tracing` level and output format; `json` lines go to the journal under systemd, `text` is for a terminal |

Unknown top-level keys are sections for modules (`ConfigSection`): `update: { channel_url,
insecure_rehearsal_channel }` of the `update` module (default `https://dl.globalart.hu/keel/` and
`false`), `host: { socket, timeout_seconds }` of the `host` module (see "The host
agent") and `dns: { zones_dir, include_dir, nameserver, hostmaster }` of KeelDNS (see "Running
KeelDNS"). A section no loaded module
claims is logged and ignored. A misspelt key inside `tls` or `log`, an unusable `listen` or
`database` value, or a file that is not YAML fails the start naming the file and the key.

## After the installation

```
systemctl status keel keel-privileged keel-update.path
journalctl -u keel -f
ps -eo user,comm | grep keel
runuser -u keel -- keel ctl keel.account.list --out table
runuser -u keel -- keel product list
runuser -u keel -- keel doctor
runuser -u keel -- keel support-bundle
curl -sS --cacert /var/lib/keel/tls/cert.pem https://127.0.0.1:1500/readyz
journalctl -u keel --no-pager -o cat | grep -oE '([0-9A-F]{2}:){31}[0-9A-F]{2}' | tail -n 1
journalctl -u keel --no-pager -o cat | grep -oE 'https://[^ "]+/setup\?key=kok_[0-9a-f]+' | tail -n 1
```

The control socket admits the uid of the user `keel` alone, root included in the refusal. Started by
root, `keel ctl`, `keel update`, `keel product`, `keel doctor` and `keel support-bundle` become the
owner of the socket for good before they do anything, so `runuser -u keel --` in front of them may be
left out. While the service is stopped there is no socket, and they become the owner of `data_dir`;
with `--socket` only the socket named there counts. `keel doctor` and `keel support-bundle` read the
file named with `--config` as `keel`, and `keel support-bundle --out` writes as `keel`, so both have to
be open to that user. `keel migrate`, `keel backup` and `keel restore` still need `runuser`.

The URL the installer prints serves the panel, the embedded shell, next to the API, over TLS
with the generated certificate. The browser warns once about the self-signed certificate; the
fingerprint the installer printed, the same the journal logs at every start, tells the operator
it is the right one, and the certificate names the host name, `localhost` and the loopback
addresses, so a host reached by another address gets a name warning as well. A `listen` of
`0.0.0.0:1500`, what the installer writes by default, is opened directly at
`https://<host name>:1500/`, and the same address typed with `http://` is redirected there; a
`listen` of `127.0.0.1:1500` is reached from another machine through an SSH port forward,
`ssh -L 1500:127.0.0.1:1500 root@host` and then `https://localhost:1500/`. Behind a reverse proxy,
`trusted_proxies` in `config.yaml` lists the proxy addresses, and the proxy speaks TLS to the
listener with the certificate or its own trust. The entry is required: a proxy left out of the list
counts as one client, so everybody behind it shares the places of one address, at most 57 connections
and 16 bodies of calls without a sign-in at the same time, and the panel turns the rest away. Where
mailboxes are read in the browser, such a proxy has to leave the path as it came and to name the host with
the port the visitor sees. In nginx that is a `proxy_pass` without a path, and `Host` or
`X-Forwarded-Host` from `$http_host`:

```nginx
location / {
    proxy_pass https://127.0.0.1:1500;
    proxy_set_header Host $http_host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
}
```

With a path in `proxy_pass` nginx decodes `%2f`, and a broken-into mail client could then reach the calls of
the panel from its page; a wrong name only leaves that page empty.

The setup link the installer printed creates the first administrator and signs them in; the same login
over the API afterwards:

```
curl -sS --cacert /var/lib/keel/tls/cert.pem -X POST https://127.0.0.1:1500/api/v1/call/auth.login \
  -H 'Content-Type: application/json' \
  -d '{"login":"<the login>","password":"<the password>"}'
```

A password that is no longer at hand is reset over the control socket:

```
runuser -u keel -- keel ctl auth.password.set principal=<id> password=<new>
```


## Backup and restore

`keel backup` as the user `keel` writes a `tar.zst` archive, by default
`/var/lib/keel/backups/keel-<version>-<instant>.tar.zst`, or where `--out` says; it never
overwrites an archive. The archive carries `manifest.json` (the keel version, the enabled
products, the schema version of every module ledger, the tables with their
columns), a `COPY` dump of every table of the schema taken in one snapshot over the kernel's own
connection, `/etc/keel/` in full (the parent directory of the configuration file the command
runs with, regular files only), `instance.id` and the TLS material under `/var/lib/keel`, and
the directories every loaded module contributes through `BackupSource`. A source reads the
configuration of its module from the context it runs in. The command runs the attach hooks of
the modules, never their start hooks, so the archive is written with the service running or
stopped. The sources of the panel product reach the agent socket the same way, without any
module starting. The kernel's `host.timeout_seconds` (60 by default) also bounds the mail archive
of a CLI backup, so a large mailbox needs it raised in the `host` section of `config.yaml`; the dump
of a database is bounded by the limit `mariadb-dump` of `agent.yaml` alone. A CLI backup must not
run at the same time as a backup of the running service. `secret.key` is included only with
`--with-secret-key`, sealed under a passphrase read from `KEEL_BACKUP_PASSPHRASE` or asked for on the
terminal; API tokens and sessions are stored as hashes, so an archive without the key holds nothing
that opens a session, and only `Secret` values (the second factor's seed, channel passwords) need it.
`keel backup inspect <archive>`
prints the manifest. `keel backup fetch` brings a scheduled copy of the panel from its storage to a
server that has nothing but the binary, see "When the server is gone" in
[docs/operator/README.md](../docs/operator/README.md#when-the-server-is-gone). The same backup runs from the screen "Backups" of the system group or with
`keel ctl backup.create` as a task that writes under `/var/lib/keel/backups/` and offers the
archive for download. Archives stay in that local directory; copying them off the host is the
operator's until the S3 target of M5.

`keel restore <archive> [--with-secret-key [--passphrase-file <path>]]` runs as the user `keel` with the service stopped.
It refuses an archive of another major version or one newer than the binary, and one naming a
product bundle the binary does not carry. It applies the binary's migrations for the products
the manifest names, truncates every table of the schema except the migration ledgers and loads
the dump parents first, so the ledgers stay the binary's and the data becomes the archive's;
tables of the archive without a table in the schema are skipped and named. The enabled set
comes back with `keel_kv`, and the next start logs what it changed. With `--with-secret-key` the
key is opened with the passphrase and written to `/var/lib/keel/secret.key`; without it, the
wrapped data key of the dump is kept when this host's `secret.key` opens it and dropped
otherwise, in which case the next start generates a new data key and the sealed values of the
dump do not open. The configuration file the command runs with is never overwritten: the
archive's copy lands beside it as `config.yaml.restored`. When `/etc/keel` is not writable by
the user `keel`, which the installer's `0750 root:keel` makes the rule, the archive's `/etc/keel`
tree lands under `/var/lib/keel/backups/<archive>.etc/` and the command says so: `agent.yaml` is
root's policy and root copies it. `keel ctl backup.restore archive=<name>` from the screen or the
socket checks the archive and writes `/var/lib/keel/restore.request`; `keel serve` consumes the
request before it opens its port, so the restore runs at the next restart. A restore that fails there
is not tried again: the next start shows a problem on the dashboard and notifies the administrators,
with the reason and with the database that serves now, and the journal of `keel.service` holds the
whole error. `hack/backup-vm.sh`
rehearses the round trip on two machines: `take` on the first, `restore` on the second, with
the second factor checked by hand afterwards.

## Enabling another product later

`keel product enable <id>` on a running installation calls `keel.product.enable` over the control
socket; the call records the change and queues the internal task `keel.restart`, which drains the
task queue, takes the pre-change dump of the database with `COPY … TO STDOUT` into
`/var/lib/keel/backups/pre-restart-<version>-<instant>/`, one file per table with a
`manifest.json`, and then makes the kernel exit with status 75. These dumps are kept by the same
rule as the pre-update ones, counted apart from them. `keel.service` carries
`RestartForceExitStatus=75` and `SuccessExitStatus=75`, so the service manager starts the service
again and the new product's modules migrate before the port opens:

```
runuser -u keel -- keel product enable <id>
```

The same buttons are on the screen "Products" of the system group, each behind a confirmation
that names the restart. `keel product disable <id>` restarts the same way and leaves the product's
tables in place as orphaned, which `keel doctor` lists. While the service is stopped the command
writes the enabled set directly and the modules migrate at the next start:

```
systemctl stop keel
keel product enable <id>
systemctl start keel
```

`keel product disable dns` on an installation where `panel` uses `dns` for its
sites is refused unless `--switch-remote` is given, after which the DNS operations of the sites
answer `unavailable` until a peer is paired. Enabling `panel` with the command installs none of its
daemons: install the packages and prepare the roots and configuration as "Running KeelPanel"
describes, or install on a fresh machine with `--product panel`.

## Uninstalling

```
./uninstall.sh            # stops and disables the units, removes them, the sockets under /run/keel, /usr/local/bin/keel and /opt/keel; ends the jobs that run (keel-job-*) and removes the limits of the tasks of the accounts
./uninstall.sh --purge    # also removes /etc/keel (config.yaml and agent.yaml), /var/lib/keel, /var/lib/keel-software, /var/lib/keel-schedule, /var/lib/keel-agent, /var/lib/keel-link, /var/lib/keel-guard, /run/keel, /run/keel-agent, /var/lib/keel-panel-dkim, /var/lib/keel-webmail, the journal keel-tasks with the output of the tasks of the accounts, the users keel, keel-mail-filter and keel-webmail, and drops the database keel and the role keel
./uninstall.sh --purge --keep-backups   # the same, leaving the archives under /var/lib/keel/backups in place
```

On a node, a server with `/etc/keel/node.yaml` and no `config.yaml` beside it, the script asks `keel agent check --stage empty` before
anything else and stops when a product keeps something there or the check does not answer within a
minute. `--with-machines` goes on without the check: what the products keep stays on the server, and no
panel manages it any more. After `--purge` the key of the node is gone and the server comes back only by a
new invitation. No database is dropped on a node. Remove the node in the panel as well, it stays listed
there until then. A second run after one without `--purge` finds no binary to ask and needs
`--with-machines`.

Both ask for confirmation unless `--yes` is passed. Without `--purge` nothing in Postgres is
touched, and `/var/lib/keel-agent` stays with the key of the agent and the records of its jobs; with
it the key is gone, and a new installation does not take back the site archives the old one signed.
On a server prepared by `keel containers setup` both also stop the containers of keel and remove
`keel-containers.service`, `keel-podman.service`, `keel-containers.slice` and, last, the
nftables table `keel_containers`; the containers, their images, volumes and `/var/lib/keel-containers`
stay, and the script prints what removes them. `/etc/containers/containers.conf.d/10-keel.conf` stays
too: it names the port of the name server of Podman, and the containers left on the server find each
other through it. The Postgres server itself is never removed. The daemons the panel installed with
`--product panel`, their packages and their configuration are left in place as well. The signer of the
mail alone is taken out of postfix, together with `keel-mail-filter.service`, `/etc/keel-mail-filter` and
`/var/lib/keel-mail-filter`: the mail goes on unsigned. `rspamd.service`, which keel masked, stays masked;
`systemctl unmask rspamd.service` gives it back. `--purge` also removes the keys in
`/var/lib/keel-panel-dkim` and the user `keel-mail-filter`.

The mail client of the browser goes as well: `keel-webmail.service`, `keel-webmail-submit.socket` and `.service`, `/etc/keel-webmail`, its line in
`/etc/tmpfiles.d` and `/etc/dovecot/conf.d/91-keel-panel-webmail.conf`, after which dovecot is restarted; the
letters stay where they are. `--purge` also removes `/var/lib/keel-webmail` and the user `keel-webmail`.

After `keel panel setup ssh` the rules in `/etc/ssh/sshd_config.d/keel-panel-access.conf` and the groups
`keel-panel-clients` and `keel-panel-shell` stay without `--purge`: with the rules gone the accounts of the
sites could log in by the keys in their own directories again. The keys in `/var/lib/keel-access/keys` stay in
force as well, and the script says so. `--purge` removes these keys first and ends the sessions of their accounts,
then it unmounts the homes under `/var/lib/keel-access/roots` and takes away the limits of the sessions. After that
it removes the rules and the groups, warns of that, and makes sshd read its files again the way the setup does, when
`sshd -t` passes and the files name every address sshd listens on; if it does not run afterwards, it is started
again. Before that it says what the files give root, for the changes of an administrator that sshd has not read
yet take effect too. When the files do not name an address, when `ss` is not there to show the addresses, or when
root runs the script over SSH and the files keep root out, may do so or leave root neither a key nor a password
they take, sshd is left alone and the script says what
to do. The accounts of the sites log in by the general rules at once all the same, since the groups the rules name
are gone; sshd forgets the rules when it reads its files the next time. A file of rules somebody has changed is
moved to `keel-panel-access.changed` beside it, or to that name with a number when it is taken, where sshd does not
read it, and sshd is left alone too: the lines of somebody else hold until it reads its files, and may be what lets
root in. A directory of
`/var/lib/keel-access/roots` is removed level by level and only when it is empty, since the files of a site may be
mounted there.

The firewall of keel is turned off by both: the agent is stopped first, as it puts the rules back every
fifteen seconds, then `keel-guard.service`, the links in `/var/lib/keel-guard` that say which rules are in
force and the nftables table `keel_guard` go, and the ports it closed are open again. Without `--purge`
the versions of the rules stay in `/var/lib/keel-guard`, but nothing loads them: keel installed again
starts with the firewall off, and it is turned on in the panel, with its trial. `--purge` removes them.
The script warns when `nft` fails or does not answer. The package `nftables` stays.

The machines of KeelVM run on after both, and `keel-vm-guests.service` is removed: nobody asks their guests to shut
down any more when the server does, so turn them off first or run `systemctl enable --now libvirt-guests` afterwards.

## The firewall

A build of keel with the feature `guard` carries KeelGuard; no release does yet. Turning the product on in
the panel, or `keel guard setup` as root, installs `nftables`, installs and enables `keel-guard.service` and
adds this section to `/etc/keel/agent.yaml`, with the file as it was kept beside it as
`agent.yaml.before-guard`:

```yaml
guard:
  drop_in_prefix: keel-guard-
  classes: { guard: { firewall: manage, always_from: [] } }
```

`firewall: watch` leaves the panel to look, to put a change back and to turn the firewall off; any other value, a
class without `firewall` and a network of `always_from` that is not one refuse every change. `always_from` lists the
networks SSH and the panel are always open to, such as `192.0.2.0/24`; the panel cannot take them away.
The setup opens and closes no port.

`keel-guard.service` loads the confirmed rules with `nft` itself before the network comes up, so a broken keel does
not leave the server without them. It has no `ExecStop`: stopping it opens nothing.

```
keel guard status    # whether the firewall is on, what waits for a confirmation and what is wrong
keel guard keep      # keeps the change that waits, from an SSH connection opened after it or from the console
keel guard off       # turns the firewall off without the panel, the agent and the database
```

When `keel` itself does not run, this turns the firewall off, and it stays off when the agent or the server
starts again:

```
systemctl stop keel-privileged.service
rm /var/lib/keel-guard/current
nft delete table inet keel_guard
```

## A server for machines

`keel vm setup`, run as root on Debian 13 with `/dev/kvm`, prepares the server for the machines of KeelVM. It
installs libvirt and QEMU from `trixie-backports`, prepares the storages and names them and the bridges in
`/etc/keel/agent.yaml`, with the file as it was before the first change kept beside it as
`agent.yaml.before-vm`. A second run changes nothing.

`install.sh --product vm` runs it for you. With the volume and the bridge in place one command brings the
panel and a server that is ready for machines:

```
curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product vm --storage local=/var/lib/keel-vm/local --bridge br0:untagged --yes
```

The volume and the bridge are yours to make, before the installation or after it. This makes the volume, with
an empty disk of the server in the place of `DISK`:

```
apt-get update && apt-get install xfsprogs
mkfs.xfs -L keel-vm /dev/DISK && mkdir -p /var/lib/keel-vm/local && echo "LABEL=keel-vm /var/lib/keel-vm/local xfs defaults,nofail 0 0" >> /etc/fstab && mount /var/lib/keel-vm/local
```

The volume of another storage needs a label of its own, such as `keel-vm-2`, in both places, and a volume is
mounted over an empty directory alone, since it hides the files that are there.

A `--storage` or a `--bridge` that is not there stops the installer before it installs anything. Without the
flags it takes what `keel vm setup` finds; when there is no volume or no bridge, the panel is installed all the
same, the installer prints the lines that make a bridge for this server and names what is missing, and
`keel vm setup` takes it in later. On a server that is installed already, run `keel vm setup` yourself after
`keel product enable vm`.

When `keel vm setup` stops inside the installer, as beside the older libvirt of Debian, with AppArmor off or
with a bridge whose ports begin in another VLAN, the panel is installed all the same and works. The report ends
with the reasons and with the command that finishes the server; run it as root when they are put right. What a
setup that stopped leaves behind:

- nothing but the panel, when it refused before its first change, as it does beside an older libvirt;
- otherwise what it did until then: `keel-vm.sources` and the pin `keel-vm` in `/etc/apt`, the packages of
  libvirt and QEMU and their hold, `libvirt-guests` switched off, `keel-vm-guests.service` with
  its drop-in, prepared storages, the section `vm` in `agent.yaml` and the file as it was before. The same command goes on from there.

```
keel vm setup --check                                    # says what would be done and changes nothing
keel vm setup                                            # takes the volumes and the only bridge it finds
keel vm setup --storage fast=/srv/fast                   # adds a storage
keel vm setup --bridge br0:untagged:120,200-299          # names a bridge and the VLANs machines may use
```

- **A storage** is an XFS volume of its own; the command neither makes nor formats one. Mount it at
  `/var/lib/keel-vm/<name>`, and it is found without a flag.
- **A bridge** with the network card in it has to be there. Without one the command prints the lines for
  netplan, systemd-networkd or `/etc/network/interfaces` that make it; keep the console of the server at hand
  when you put them in. Over a bond or a VLAN it says in words what to do, since lines for a card would break it.
- Without a volume or a bridge the command still ends well and says what to add. When anything else is missing
  after its work, such as the isolation of the machines, it ends with an error.
- Proxmox VE is refused, although it is a Debian 13: it keeps machines and packages of its own.
- When the server goes down or restarts, `keel-vm-guests.service` asks the guests of KeelVM to shut down and waits for
  them, 3 minutes at most. `journalctl -b -1 -u keel-vm-guests` names those that did not.
  After a `systemctl stop keel-vm-guests` by hand the unit is inactive and asks nobody when the server goes down: run
  `systemctl start keel-vm-guests`. On a server prepared by an older version run `keel vm setup` again after the
  update, which does not turn the unit on by itself, and again when you add a storage to `agent.yaml` by hand.
- Machines libvirt keeps for somebody else are not touched. The command then also leaves `libvirt-guests`,
  the autostart and `apt-mark hold` alone and says so.
- A libvirt older than 12.8.0 is not upgraded; the command stops before it changes anything and prints the
  commands that do it.
- When apt does not work with the source the command adds, as when the server names `trixie-backports` with
  another `Signed-By`, the command takes the source away again and says what to change.

`keel agent check --stage running --product vm`, run as root, tells afterwards whether the server is ready:
KVM, the version of libvirt, AppArmor, the storages and whether they clone files, the bridges and whether they
filter VLANs, the hold of the packages, and who besides root is in the group `libvirt`. On a node `keel doctor`
shows the same rows. On the server of a panel it does not, since there it runs as the user `keel`, who reads
neither `agent.yaml` nor the socket of libvirt.

## Trying the installer in a container

The container refusal exists because the update path unit and the host agent do not work there; for a
throwaway test bed with systemd as PID 1 (`--privileged --cgroupns=host` with `/sys/fs/cgroup`
mounted) `KEEL_INSTALL_ALLOW_CONTAINER=1` skips that one check and prints a warning. It is for
testing the script, never for running an installation.

## Proving on a machine

What needs root, a real service manager or a real bind is proven by the operator on a virtual
machine with the scripts under `hack/`, run from a checkout; each prints what it checks and exits
non-zero on the first failure, and its transcript is what the exit checklist of the milestone
records. The scripts that call the panel take the address from `config.yaml` and verify the
certificate against it, so the installation listens on an address the certificate names: the
steps that install pass `--listen` themselves, and an installation made by hand for a script is
made with `--listen 127.0.0.1:1500`.

| Script | What it proves |
|---|---|
| `hack/install-vm.sh prepare <archive> <dir>`, then `run <dir> --product <id>` on the machine | `curl \| bash` from a rehearsal channel signed with a rehearsal pair on a fresh machine: the units, the processes running as root, the policy and the setup link; `curl \| sh` stops with the bash line |
| `hack/update-vm.sh prepare <archive> <dir>`, then `run <dir>` and `kernel <dir>` | the root half of an update and its rollback through the path unit, and the kernel half through `keel update apply --wait` against the rehearsal channel |
| `hack/backup-vm.sh take <archive>` on one machine, `restore <archive>` on another | a backup with `--with-secret-key` restored on a second installation of the same products; the second factor is checked by hand afterwards |
| `hack/doctor-vm.sh [dir]` | `keel doctor` green against the real units, a bad mode named, and a support bundle free of secrets |
| `hack/product-vm.sh <id> [<function>]` | `keel product disable` and `enable` on the running service: the exit 75, the restart, the dump, the orphaned tables and the function answering again |
| `hack/host-vm.sh [--cleanup]` | the agent: an account inside the range running a program, a zone rendered, checked, reloaded and served, a broken template rolled back without a restart of `named`, and an operation outside `file_roots` refused and found in the journal |
| `hack/dns-vm.sh install <archive>`, then `run [--browser-zone <name>]` | KeelDNS on bind: zones created over the control socket and with a token answered by `dig`, and a broken zone template rolled back while `named` keeps answering |
| `hack/panel-vm.sh install <archive>`, then `run` | `install.sh --product panel` on a clean Debian 13 machine with every package, unit and root checked; KeelPanel's hosting users: an account `<name>` inside the range with its home `/var/www/<name>`, the shell granted and taken back, locked by the suspension of its account and unlocked by the resumption, and removed with its home when the account is deleted; a site served through its pool, `403` while suspended |
| `hack/panel-vm.sh ssl <domain> [--production]` | a site on a real domain with a certificate from Let's Encrypt staging, or production with the flag, served over TLS, printing the subject, issuer, expiry and fingerprint nginx served |
| `hack/panel-vm.sh db`, `mail`, `ftp`, `files`, `backup`, `config`, `services` | each module against the real daemon: MariaDB grants that leave a sibling closed, mail delivery and logins, the FTP chroot, the file manager as the user, a backup restored and refused after a changed byte, a refused and an accepted override, and the units started and stopped |
| `hack/bridge-vm.sh install <archive>`, then `run` | `panel` beside `dns` on bind, nginx and php-fpm: a site with its zone served by named under one account, a taken zone refused on the domain field, the disable refusal and the switch to `dns-peer` across a restart and back |
| `hack/peers-vm.sh install dns <archive> <address>` on one machine and `install panel <archive> <address>` on another, then `trust`, `code`, `pair`, `check` and `revoked` as each step prints | `panel` on one machine reaching `dns` on the other: pairing by code, a site whose zone named serves on the other machine in the account of the site's customer, a taken zone refused on the domain field, the one-time key opened in a browser with the link as actor in the trail, the zone's signed event received once though sent twice, `svc.dns.zones.open` twice with one key giving one service, and a revoked token and a deleted link answering `401` |
| `hack/secondary-vm.sh install primary <archive> <address>` on one machine and `install secondary <archive> <address>` on another, then `trust`, `code`, `pair`, `secondary`, `primary` and the later steps as each prints | KeelDNS as a secondary of a primary with `dns` and `panel`: the pairing by code, the server created with an address and with a name that resolves, both zones answered authoritatively by the secondary with the primary's serial and the long TXT whole, a change arriving within 10 seconds by a signed NOTIFY, a transfer and a recursive query refused without the key, a held replica, a suspended account's zone removed and restored, a rotation with no answer missed, and a deleted server leaving the copies served and `dns.primary.failed` raised until the secondary deletes its primary |

## Left to later milestones

- Pinning the certificate of a paired installation in its link. Until then an installation reaches
  a neighbour whose certificate the trust store of the system admits, so two installations with
  self-signed certificates each add the other's `/var/lib/keel/tls/cert.pem` to that store, as
  `hack/peers-vm.sh trust` does, and are reached under an address their certificates name, the
  address of `--listen` for a generated one.
- ACME for the listener's certificate, the certificate button of the settings and the problem of
  a certificate about to expire; until then the pair is the generated one or the operator's.
- Backup targets other than the local directory, for the installation backup and the site
  archives alike: the S3 target and the crate `keel-storage`.
- The findings of the M5 security review recorded without a fix: an FTP directory the hosting
  user turns into a link is followed at login with that user's rights; a mail domain for a name
  with no zone on this host needs no proof of control; a zone inside another account's zone; the
  template variables the agent takes from the kernel unchecked.
- The terminal and VNC of the panel, and a sweep of the transfer files a crash leaves behind.
- A bound on the owner of a placement: a finding of the M4 security review recorded without a
  fix. The other finding, the plain `http://` channel and the head that never expired, is closed
  by the https-only channel and the `expires_at` of the head.
- A stuck operation is bounded per process, not per operation; the global lock can be held for the
  sum of the limits of the processes of one operation.
- The allowlist of packages covers removal too: an admitted caller can remove any allowlisted
  package, dependencies included.
- The restore across a contract is run by hand after `rollback --restore`, as shown above.
- Deleting an account whose principals toggled a plugin fails with `keel.account.error.rows_remain`
  in a build with the `plugins` feature; the release binary has no plugin host.
- Call counters and latency histograms; the support bundle carries `/readyz` in their place.

## Checks CI runs

`hack/check-release.sh` packages the built binary with `hack/release.py --dry-run` into a
directory, verifies the signed manifests (the heads with `keel-release verify --head`, which
refuses a manifest without an `expires_at`), the archive and its digest, checks that the heads
carry an `expires_at` 30 days ahead and the manifests of the versions none, that
`hack/release.py --refresh` signs a head again with a later `expires_at` and changes nothing else
byte for byte, that a head whose payload was changed is not refreshed, that a `beta` channel without
a head is skipped and a `stable` one without a head fails, that the refresh workflow builds
`keel-release` without secrets and shares its concurrency group with the release workflow, and feeds the dry run's channel to `keel privileged update --from-request` in a
temporary tree with a stub `systemctl`.
`hack/check-install.sh` runs `bash -n` and shellcheck over the scripts, checks that `--help`
prints the usage, that the four unit files exist, are installed and removed by the scripts, that
`keel.service`, `keel-privileged.service` and `keel-update.path` are enabled, that
`keel.service` is `Type=notify` with the watchdog while `keel-privileged.service` and
`keel-update.service` run as root, that the path unit watches `/var/lib/keel/update.request`
and starts the oneshot, that the installer embeds the committed release key, verifies the
manifest signature before it unpacks, checks the archive against the manifest's sha256, allots
the uid range and writes it under `uid_range` of the policy written from `deploy/agent.yaml`
(one `uid_range` line, a section per first-party product), waits for the readiness notification,
creates no administrator over the socket and prints the setup link, and, against the built
binary, that every subcommand and flag the units, the scripts and this README call exists in
`keel --help`, that every function they call is defined in the workspace, and that
`config-sample.yaml` parses. Where an OpenSSL 1.1.1 or newer is on the path it also sources
`install.sh` and runs its verification against a manifest signed with a rehearsal pair, which
must be accepted, and against another key, a tampered signature, a tampered payload and a plain
JSON file, which must be refused with no payload written; it reads a rehearsal channel through
`fetch_from_channel` with a stub in place of the download and requires a fresh head to reach the
unpacking and an expired head, a head without an `expires_at`, the manifest of a version served
in the place of the head and a `date` that prints nothing, no number or fails to stop before it,
while a `--version` of the channel still reaches the unpacking under an expired head and a broken
`date`; it requires `--channel-url` with an `http://` address to be refused without
`--insecure-rehearsal-channel` and the `config.yaml` it renders to carry the channel and the
setting for a rehearsal over `http://` and nothing for `https://`; and it runs the uid allotment against
a stub `getent` and a subordinate range file. It also runs the step that sets `update.channel`
against a stub of the binary, and `hack/prove-binary.sh` runs it against a running one.
`hack/install-vm.sh` is the operator's proof on a
fresh machine: it serves a rehearsal channel and the installer, checks that `curl | sh` stops
with the bash line, runs `curl | bash -s -- --product demo` against them and checks the units,
the processes running as root, the policy and the setup link.
