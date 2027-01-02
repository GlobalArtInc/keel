# Delivery and operations

This document describes how Keel reaches a customer's server and is operated there: the shape
of the binary, the filesystem layout, Postgres as part of the delivery, the systemd units and the
privilege boundary between them, installation and first start, TLS, the startup configuration,
updates and rollback, backup and restore, observability, and the diagnostic tooling. One delivery
loop serves every product of the line, including products that never touch the operating system.

## One installation per host

Keel is installed once per host: one binary `keel`, one process, one database, one privileged
agent, one set of directories and units, one update. A product is installed by enabling its
bundle on that installation: `install.sh --product <id>[,<id>]` on a clean server,
`keel product enable <id>` on an existing installation; `keel product disable <id>` stops loading
the product's modules and leaves their tables in place as orphaned. A customer may install
KeelPanel alone; adding KeelDNS to the same host later is one `enable` and one restart. The
delivery loop is the same whatever is enabled: a host on which no enabled product manages the
operating system runs the privileged unit with the `update` policy alone
([06-host.md](06-host.md)).

Keel is installed only on a clean server, never in a container: `install.sh` refuses a host that
already carries `/opt/keel` or `/var/lib/keel` (use `keel product enable`) and refuses to run
inside a container, where the path-unit bridge for updates does not work. With `panel` it also
refuses, before any change, a host where the owner has set the virtual domains of postfix or
configured dovecot, or whose accounts have mail the panel's dovecot configuration would hide.
Container delivery and Windows are outside the project ([01-overview.md](01-overview.md)).

## The binary

Keel is one static binary `keel` carrying the kernel, the system modules and the module sets of
every first-party product, with the one shell build embedded:

- Built for musl with rustls. The frontend is embedded through rust-embed, brotli-compressed,
  served as immutable assets addressed by content hash; it is the one shell application with the
  views of every product, and the shell loads only the products `/boot` names
  ([08-frontend.md](08-frontend.md)). `pnpm build` in `frontend/` writes `frontend/dist/shell`
  and must precede `cargo build -p keel-bin`, since `embed_frontend!` reads the directory at
  compile time; CI and the Build workflow run the two in that order. The build pre-compresses:
  `tools/compress.mjs` writes a brotli twin `<name>.br` beside every asset it makes smaller, and
  the kernel answers the twin with `Content-Encoding: br` and `Vary: Accept-Encoding` when the
  client admits `br`, never by its own name. A hashed name — a stem ending in a dash and at least
  six alphanumerics with a digit or an uppercase letter among them — is answered
  `Cache-Control: public, max-age=31536000, immutable`; `index.html` and every other unhashed
  file `no-store`. A `GET` or `HEAD` outside `/api/`, `/healthz`, `/readyz` and `/brand/` that
  names an embedded file answers it with the content type of its extension; a path whose last
  segment carries no extension the shell build emits — `js`, `mjs`, `css`, `map`, `woff2`,
  `woff`, `svg`, `png`, `ico`, `json`, `txt`, `br` — answers `index.html`, so `/f/note.list`
  reaches the shell while `/missing.png` is `404` and `/api/v1/nothing` keeps its envelope. Every
  HTML answer carries `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src
  'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self';
  frame-ancestors 'none'; base-uri 'self'; form-action 'self'`, `X-Content-Type-Options: nosniff`
  and `Referrer-Policy: same-origin`, and the shell carries no inline script: the phoenix theme
  boot script is written to `dist/shell/theme-boot.js` from the library's constant and loaded from
  the head. `nosniff` is set on every asset answer. Every other answer of the kernel that has no
  policy of its own, such as one of `/api`, `/healthz`, `/readyz` or `/mcp` and a script, carries
  `default-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'`, so none of them
  becomes a document with the rights of the panel. No answer carries `Cross-Origin-Opener-Policy`: the
  page of another service under a path ("A path of another service") has `same-origin`, and the same
  value here would give it a hold of the window of the panel.
- No C libraries. CI checks the binary with `ldd`: systemd is driven by executing `systemctl`
  rather than through D-Bus, SFTP is done with russh, and there is no libssh2, openssl or
  librdkafka. Any C dependency breaks the static musl build, so "no C libraries" is a rule backed
  by the CI check rather than a preference.
- Translation bundles are exported from OwnLate at build time and baked into the binary; the
  customer's server is assumed to be offline with respect to the translation service.
- The M2 acceptance criterion caps the binary with the embedded frontend at 40 MB
  ([../plan.md](../plan.md)); the Build workflow prints the size of the musl release build with the
  `demo` bundle and fails at 40,000,000 bytes. The M2 closing build measures 19.8 MB, 19,822,864
  bytes, as a stripped `x86_64-unknown-linux-musl` release with thin LTO
  ([11-decisions.md](11-decisions.md)). M5 set the cap for the release binary carrying `dns` and
  `panel` at its start, 42,000,000 bytes; the secondary DNS servers raised it to 45,000,000, and
  0.7.0 to 48,000,000: its candidates grew by about 0.3 MB each, from 42,757,392 bytes at rc.5 to
  45,150,928 at rc.8, with databases on servers of their own, the home page and the workspace tabs
  and without a new dependency; sign-in through outside services and passkeys added no crate either,
  and `keel-system` is compiled for size (`opt-level = "s"`) as the crates of the products are.
  0.8.0 raised it to 60,000,000 for containers and Kubernetes, which took it to 59,636,560 bytes at
  rc.15, and then to 66,000,000: PostgreSQL for the clients brought rc.16 to 60,517,680, and the rest
  of the Kubernetes sections and charts took rc.39 to 65,610,704. The publication of a container on a
  domain and the client of an S3 storage brought rc.40 to 66,217,264, and the cap went to
  70,000,000 bytes for the backups on such a storage and MariaDB from the panel that follow. The
  release profile then went from fat LTO to thin LTO, both with `codegen-units = 1`, to shorten the
  release build: on a four-core runner it takes 395 s from nothing and 296 s with the dependencies
  ready against 796 s and 667 s, and the binary grows from 66.2 MB to 75.6 MB; thin LTO over 16
  codegen units was slower, 468 s, and larger, 93.1 MB. The cap went to 80,000,000 bytes with it.
  The copies of sites in a storage brought rc.49 to 79,846,384 and the terminal of a container the
  next build to 80,059,792, without a new dependency, and the cap went to 85,000,000. The backups of
  databases on other servers, the containers turned on from the panel and the installation of the
  programs of a component brought rc.63 to 84,978,384 and the next build to 85,256,944, again code of
  the product, and the cap went to 90,000,000 for the rebuilding of a server from its copies and for
  a second server. The check of the DNS records of a mail domain and the reading of the panel by an
  assistant brought 0.8.0-rc.77 to 89,337,808, so `hack/size-cap` holds 100,000,000 bytes for the
  signing of mail, the firewall, the catalogue of applications and the changes made by an assistant. The
  mail client brought 0.8.0-rc.100 from 92,644,688 to 97,602,672 bytes. With KeelVM in the release the
  binary takes 105,506,160 bytes with thin LTO, above the cap, so the release profile went back to fat
  LTO and the cap stayed: 91,940,208 bytes, built on a four-core runner in 1112 s from nothing and 962 s
  with the dependencies ready against 543 s and 416 s, and the linker takes 8 GB of memory instead of
  4 GB.
  `hack/check-size.sh` measures the stripped musl binary against it with `wc -c`, in the Build workflow after
  `hack/check-size-test.sh` has fed it a file of exactly the cap, one byte more, a
  cap given as an argument and a cap file without a number, and in the release workflow in place of
  its 40 MB limit. The last size measured before the cap, at the start of M5, was 33,777,536 bytes;
  the secondary DNS servers brought it from 41,774,352 to 43,187,472 bytes, code of `dns-zones` and
  of the generics it uses rather than a new dependency.

The binary exposes the following subcommands:

| Subcommand       | Runs as      | Purpose                                                              |
|------------------|--------------|----------------------------------------------------------------------|
| `serve`          | `keel`       | the kernel process: HTTP/TLS listener, control socket, modules       |
| `ctl`            | `keel`, or root, which becomes it | calls functions over the control socket; the caller is identified by peer credentials |
| `privileged`     | root         | the single privileged code path: policies `update` and `host`        |
| `agent`          | root         | the console of this host: `status` and the commands the products bring, over the agent socket, without the panel ([13-cluster.md](13-cluster.md), "Who calls the agent"); `check` runs before Keel is installed too and as any user ([13-cluster.md](13-cluster.md), "Checks of a server") |
| `migrate`        | `keel`       | migration operations                                                 |
| `product`        | `keel`, or root, which becomes it | lists, enables and disables product bundles                          |
| `update`         | `keel`, or root, which becomes it | checks the channel, applies an update or rolls back, over the control socket |
| `backup`         | `keel`       | produces the backup archive                                          |
| `restore`        | `keel`       | restores an archive with the service stopped                         |
| `doctor`         | `keel`, or root, which becomes it | checks the installation                                              |
| `support-bundle` | `keel`, or root, which becomes it | collects a redacted diagnostic archive                               |

The control socket admits the uid of the service alone and refuses root. The clients of the socket,
`ctl`, `update`, `product`, `doctor` and `support-bundle`, started by root, therefore become the owner
of the socket before the first thread of the process starts: the configuration is read, the owner is
taken from the socket itself (a socket, not a link, in a directory of the same owner), the
supplementary groups, the gid and the uid of its account are set in this order, and the command goes
on only when the three ids are those of the account and uid 0 cannot be taken back. A step that fails
ends the command; none of them continues as root. Without a socket, which is a stopped service, the
owner is that of `data_dir`, a directory and not a link; with `--socket` the configuration is not read
and only that socket counts. Root as the owner, or neither path present, changes nothing. `doctor` and
`support-bundle` read the configuration again afterwards, so a file the service cannot read is not
reported as good. The rule of admission on the side of the service is the same for everybody.

`product` is a client of `keel.product.*` over the control socket while the service runs (the
call requests a restart), and a direct write of `keel_kv.products` under the
`keelinst` lock while it is stopped; the enabled set is read once at boot. The direct path came
first, in M0; the socket path and the restart came with the operator plane of M4. Any bundle the
binary carries may be enabled: there are no editions and no license keys. `product enable` installs
no programs: for a product that needs some it prints a line that names them, and the button Finish
of the panel installs them ([05-modules.md](05-modules.md#programs-a-product-needs)). The restart is a
distinguished exit status: the switch queues the internal task `keel.restart`, which drains the
task queue, takes the pre-change dump into `backups/pre-restart-<version>-<instant>/`, removes the
others by the rule of the pre-update dump and then makes the kernel exit with status `75`;
`keel.service` carries `RestartForceExitStatus=75` and `SuccessExitStatus=75`, so the service
manager starts it again and the journal does not count the exit as a failure. A restart requested
before the running process started is answered as already applied, and a second request while one
is pending is a conflict; without a task runner in the composition the function still answers
`restart: true` and the change takes effect at the
next start. `product list` prints every bundle the binary carries as
`<id>\t<enabled|disabled>\t<version>`, and an enabled id the binary does not carry as
`not carried by this binary`; `serve` refuses to start in that state, naming the id and the
bundles it knows. `migrate` runs the kernel's migrations, then those of the loaded modules, and
prints the applied migration names per module (`kernel: applied …`, `note: up to date`) and the
modules left orphaned. The `serve` subcommand creates the socket's parent directory when it is
missing, next to `secret.key` and `instance.id` under `data_dir` at first start.

`ctl` uses the same call envelope as HTTP ([10-contracts.md](10-contracts.md)); the level granted
over the local socket is `owner` ([03-access.md](03-access.md)):

```
CLI:  keel ctl dns.zone.edit id=01J9Q3… ttl=300 --as alice --out json     (same envelope; --out table by ui.columns)
```

The parameter syntax of `ctl` (`a.b=v`, repeated keys, `@file.json`, or JSON only) is an open
question ([11-decisions.md](11-decisions.md)); M0 implements `key=value` pairs whose value is
JSON when it parses and a string otherwise, with the last of repeated keys winning, plus
`--out json|table`, `--lang` for the table headers and `--socket` for another socket path. The
global `--config <path>`, or `KEEL_CONFIG`, names the configuration file of every subcommand.
Exit codes are `0` for a successful call, `1` for an error envelope or a failure and `2` for a
usage error; the socket protocol behind `ctl` is in [10-contracts.md](10-contracts.md).

Tables left behind by a disabled product, or by a module the binary no longer composes, stay in
the database as `orphaned`; the explicit schema prune that removes them is a deliberate operator
action, not part of a routine migration run ([04-storage.md](04-storage.md)). Which command hosts
it is not fixed here.

## Filesystem layout

One installation per host; nothing is namespaced by product:

| Path                        | Contents                                                          |
|-----------------------------|-------------------------------------------------------------------|
| `/opt/keel/versions/<ver>/` | one unpacked release per version; an update leaves three          |
| `/opt/keel/bin/current`     | symlink to the active version; switched by the update             |
| `/opt/keel/bin/previous`    | symlink to the version before it, the one a rollback returns to   |
| `/etc/keel/config.yaml`     | startup configuration; may be absent                              |
| `/etc/keel/agent.yaml`      | host agent policy, one file with a section per product            |
| `/etc/keel/node.yaml`       | makes the host a node of a cluster: its panel, the authority and its number; root's alone, mode 0600 |
| `/etc/keel/templates/`      | operator overrides of `ConfigTemplate` contributions              |
| `/var/lib/keel/secret.key`  | AES-GCM key for `Secret` values, mode 0600, generated at first start |
| `/var/lib/keel/instance.id` | instance identity                                                 |
| `/var/lib/keel/restore.unfinished` | the restore that did not end, mode 0600 |
| `/var/lib/keel/tls/`        | self-signed or operator-supplied certificate and key              |
| `/var/lib/keel/backups/`    | backup archives and the pre-update and pre-restart dumps          |
| `/var/lib/keel/backups/databases/` | copies of databases on other PostgreSQL servers, mode 0700 |
| `/var/lib/keel/plugins/`    | installed plugins                                                 |
| `/var/lib/keel/tasks/`      | task logs and output files, `<id>.log` and `<id>.out` per task    |
| `/run/keel/core.sock`       | control socket of the kernel (`ctl`)                              |
| `/run/keel/agent.sock`      | host agent socket                                                 |
| `/run/keel-agent/`          | credentials of a job while it starts, root's alone                |
| `/run/systemd/system/keel-job-.service.d/` | the step that records how a job ended                             |
| `/run/keel-update/`         | `result.json`, how the last update request ended; owned by root   |
| `/var/lib/keel-software/`   | jobs and logs of the software installer; owned by root            |
| `/var/lib/keel-schedule/`   | the tasks the hosting accounts run by the clock, what of them runs, and the results the panel has not taken yet; root's alone |
| `/etc/systemd/system/keel-panel-.slice.d/limits.conf` | memory and processes of all tasks of one account together, from the class `schedule` of `agent.yaml` |
| `/etc/systemd/journald@keel-tasks.conf` | the size of the journal `keel-tasks`, where the output of these tasks goes |
| `/var/lib/keel-agent/`      | `archive.key`, the key the host agent signs its archives with, and `jobs/`, the records of its jobs; root's alone |
| `/var/lib/keel-agent/contact.json` | on a node, when the panel last recorded it and whether it revoked it |
| `/var/lib/keel-agent/update/` | on a node, `trial.json`, `held.json` and `last.json`: the update on trial, the held version and the last update |
| database `keel`             | all tables of every enabled product, in the host's Postgres       |
| cluster `17/clients`        | databases of clients, only after PostgreSQL is installed in the panel |

Products on one host share the unix user, the sockets, the listen port, the session cookie
`__Host-Http-keel_session` and the database. What remains per product is the drop-in prefix
`keel-<product>-` for configuration files it owns and the operating-system user prefix, both in
the product's section of `agent.yaml` ([06-host.md](06-host.md)).

## Postgres as part of the delivery

Postgres is the only storage dialect of the line ([04-storage.md](04-storage.md)). Because Keel is
installed on the customer's own server, Postgres becomes part of what is delivered:

- `install.sh` installs Postgres from the distribution's packages if no server is present;
  if a server is already there it only creates the role `keel` and the database `keel`. The
  minimum version is 15, which Debian 12, Ubuntu 24.04 and RHEL 9 ship.
- The kernel connects over the unix socket with peer authentication under the unix user `keel`;
  the default connection string is `postgres:///keel?host=/run/postgresql`. An external database
  — a managed service or a shared server — is the same `database` parameter with a TCP URL and
  the password taken from `${KEEL_DB_PASS}`. The pool holds 20 connections, connect and acquire
  timeouts are 10 s, and `search_path` is set to the installation's schema `keel`.
- Keel never manages a server it does not own: it touches only its own role and database. The one
  server it does own is the cluster `17/clients`, which an administrator installs from the panel for
  the databases of clients. It runs beside the server above under its own user, port and unit, and
  the agent refuses to stop, restart or remove any other PostgreSQL of the host
  ([06-host.md](06-host.md), "PostgreSQL for clients"). `keel backup` does not hold it.
- An update does not touch Postgres at all.
- Leadership for cron and the single task worker are taken with `pg_advisory_lock`; migrations
  run under a session lock before the port opens.
- `doctor` checks the server version, the socket, the role's rights and free space. An
  unreachable database raises a problem on the dashboard ([05-modules.md](05-modules.md)).

This is a recognised risk: one more service on the customer's server, with a version chosen by the
distribution, its own memory footprint, possibly a pre-existing server configured by someone else,
and a major Postgres upgrade arriving together with an operating-system upgrade. The measures are
the minimum version check in `doctor`, the rule that Keel manages only its own role and database there,
the logical dump before every update, and the dashboard problem when the database is unavailable.
Whether to keep installing from distribution packages or to ship a private Postgres under
`/opt/keel/pg` is an open question (see the end of this document).

## Processes and privilege

The kernel process is never root. Each installation has exactly one privileged code path: the
`privileged` subcommand of the same binary, run under a root unit with policies. The `update`
policy is always present; the `host` policy is used only while an enabled product names the
`host` module. The `update` system module talks to the root unit through a request file, never
through `keel-host`.

| Unit                      | User   | Role                                                   |
|---------------------------|--------|--------------------------------------------------------|
| `keel.service`            | `keel` | the kernel (`serve`); `Type=notify`, `WatchdogSec`     |
| `keel-privileged.service` | root   | the privileged code path (`privileged`)                |
| `keel-update.path`        | root   | watches `update.request` and triggers the update       |
| `keel-update.service`     | root   | the oneshot the path unit starts (`privileged update`) |

The kernel unit is hardened: `NoNewPrivileges`, `ProtectSystem=strict`, a capability bounding set
of `CAP_NET_BIND_SERVICE` only, `MemoryMax=50%` and `LimitNOFILE`. Unit files ship with the
release under `deploy/systemd/` and are refreshed by the update; the installer enables
`keel.service`, `keel-privileged.service` and `keel-update.path`, and the oneshot carries no
install section, since it must never run at boot. A product that makes the kernel itself write
outside `/var/lib/keel` and `/run/keel` extends `ReadWritePaths` with a drop-in of its own,
`/etc/systemd/system/keel.service.d/keel-<product>.conf`, which an update leaves alone: `panel`
adds its transfer root `/var/lib/keel-panel-transfer`, where the kernel stages the uploads and
downloads of the file manager. Every other root of a product is written by the host agent as root
and needs no drop-in.

`keel.service`:

```
[Service]
Type=notify
User=keel
Group=keel
NotifyAccess=main
ExecStart=/opt/keel/bin/current serve
Restart=always
WatchdogSec=60
TimeoutStartSec=300
RestartForceExitStatus=75
SuccessExitStatus=75
StateDirectory=keel
RuntimeDirectory=keel
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths=/var/lib/keel /run/keel
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
AmbientCapabilities=CAP_NET_BIND_SERVICE
MemoryMax=50%
```

`keel serve` writes the notify socket named by `NOTIFY_SOCKET` itself, no library between:
`READY=1` once the migrations ran and the port answers, `WATCHDOG=1` every half of
`WATCHDOG_USEC`, `STOPPING=1` when it drains. `TimeoutStartSec=300` leaves the migrations of a
large installation time before the first `READY=1`.

A stop goes from the outside in, within the 30 seconds of the unit's `TimeoutStopSec`:

1. The control socket and the listener take no new connection and give the open ones 5 seconds, both at
   once. No byte stream is opened any more, and every open one is closed with the code 1012, which
   tells the browser to connect again; within the same 5 seconds the clients are told and the ends
   are audited, and a stream that has not closed by then is counted in a warning in the log
   ([10-contracts.md](10-contracts.md), "Byte streams").
2. The calls that run apart from their request, whether their client waits or left
   ([02-functions.md](02-functions.md)), and the `after_commit` callbacks have what remains of these 5
   seconds. A write over it is cut and rolled back, with a warning that names its function and request
   id, and the stop gives the cut ones 250 ms to end. A callback goes on, and so does a `mode: read`
   call: one that holds a question open is released only by the stop of its module.
3. The modules stop in reverse order, the task worker giving its running jobs 20 seconds.
4. Those `mode: read` calls and what the jobs left behind, callbacks and calls through the `Caller`,
   have 5 seconds more, but not past the 28th second of the stop; what still runs is cut with the same
   warning and the same 250 ms, which these limits include, and nothing new starts. What they write
   after the audit has stopped has no audit row, and the log says so.
5. The pool closes.

With every limit used up that is 5 seconds, 250 ms, the worker's 20 and 2.75 seconds: 28 of the 30.
A plugin that does not end when told to adds up to 5 seconds of its own to step 3, outside this sum.

A write that was cut leaves no audit row, only the warning. One cut while its `COMMIT` was on its way
may stand in the database all the same; the warning is then its only trace.

`keel-privileged.service`, always installed; it serves the host catalogue only while an enabled
product names `host` and the `update` policy otherwise:

```
[Service]
ExecStart=/opt/keel/bin/current privileged --socket /run/keel/agent.sock --policy /etc/keel/agent.yaml
User=root
Restart=always
```

`keel-update.path`, present in every installation, starts the root oneshot `keel-update.service`
when `update.request` appears:

```
[Path]
PathExists=/var/lib/keel/update.request
Unit=keel-update.service
```

```
[Service]
Type=oneshot
User=root
ExecStart=/opt/keel/bin/current privileged update --from-request
TimeoutStartSec=1800
```

The request carries the version, the channel and the requesting principal, for example
`{"version":"1.3.0","channel":"stable","requested_by":"admin"}`; the root side downloads
`versions/1.3.0`, verifies the Ed25519 signature and the sha256, switches the symlink, refreshes
the unit files from the release and restarts `keel-privileged.service` together with
`keel.service`, so the privileged process is always the build of the kernel. The design fixes the
four unit files, the file the path unit watches and the order of steps in the update. The flag
spellings are those of `keel privileged --help`: `--socket` and `--policy` with the defaults
above, `--node /etc/keel/node.yaml`, the file that makes this host a node of a cluster, `--user
keel`, the account the agent socket admits beside root at the console
([13-cluster.md](13-cluster.md), "Who calls the agent"), and `--templates /etc/keel/templates`, the
operator's template overrides; `update --from-request` with
`--request`, `--result`, `--channel-url` (an `https://` base, a `file://` URL or an absolute
directory; an `http://` base only together with `--insecure-rehearsal-channel`), `--opt`,
`--unit-dir`, `--systemctl` and `--release-key`, which exist so that a test or a rehearsal drives
the whole sequence in another tree with a stub `systemctl` and a channel directory; and `update
rollback [--restore <archive>]`. Everything the root side does is fixed by its flags, never by the
request. The host agent's policy file `agent.yaml`, its operation catalogue and its impersonation
rules are described in [06-host.md](06-host.md).

## Installation and first start

`install.sh --product <id>[,<id>]` refuses a host that already has an installation and refuses a
container (see above), then performs, in order:

1. With `panel` among the products, `apt-get update` and a check that the candidate of
   `dovecot-core` is 2.4 or newer. A host whose sources offer an older one, as Debian 12 and
   Ubuntu 24.04 do, or none at all is refused before anything is installed; `dns` alone
   installs there.
2. Verification of the Ed25519 signature of the release manifest.
3. Postgres from the distribution's packages if no server is present; otherwise nothing is
   installed.
4. The Postgres role `keel` and the database `keel`.
5. The unix user and group `keel`, including the uid range the host agent is allowed to manage
   ([06-host.md](06-host.md)): the first block of 65536 uids from 100000 upwards that no account
   and no subordinate range of `/etc/subuid` or `/etc/subgid` touches, written into
   `/etc/keel/agent.yaml` as `policy.uid_range: { from, to }` together with the section of every
   first-party product from the `deploy/agent.yaml` the release carries.
6. The directories listed above.
7. The systemd units.
8. Nothing for TLS: the binary generates the self-signed pair itself at first start, and the
   installer reads its fingerprint from the journal and prints it.
9. `keel product enable <id>` for each requested product, run as `keel` against the fresh
   database before the first start; the kernel migrations run there.

On first start the kernel generates `secret.key`, `instance.id` and the instance's Ed25519 key,
sealed in `keel_kv` ([07-ecosystem.md](07-ecosystem.md)), reads the enabled products,
runs the kernel migrations and then the migrations of the loaded modules in `requires` order
under a session lock, and only then opens the port ([04-storage.md](04-storage.md),
[05-modules.md](05-modules.md)). It prints a one-time link with a `kok_` login key to
`keel.setup.admin`, a guest-level function that exists only while the installation has no
administrator. The binary starts without `config.yaml` against the default database; that is an
M0 acceptance criterion.

`install.sh --node` makes a server a node of a panel elsewhere ([13-cluster.md](13-cluster.md#installing-a-node)).
It shares the verification of the release with the steps above and none of the others: Postgres, the
database, `config.yaml`, `/var/lib/keel`, `keel.service` and `keel-update.*` belong to a panel.

On an enrolled node the same command with a newer `--version` updates it
([deploy/README.md](../../deploy/README.md#updating-a-node)). The script follows the rule of
`keel privileged update --from-request` in bash and does not call it: that command takes the request of
a panel, puts every unit of the release on the host, `keel.service` and `keel-update.*` among them, and
counts a version as started once `keel.service` has restarted, which a node does not have. A node counts as started
when `keel-privileged.service` and `keel-link.service` are active and the agent answers. The return keeps
the rule of an update: the binary is there, and both manifests verify and carry the same `contract`.
`/opt/keel/node-update` holds the new version, the one before and what `bin/previous` named, from before
the links are switched until the update has ended, so that a cut off update finds its way forward and back.

Once that record is gone, the script calls `keel privileged update prune`: the removal of old versions
that an update of a panel ends with ("Updates" below), as a command of its own. It works from the
installation alone and needs no request, channel, release key, database or panel. It exits with 0 also
when it warns and leaves everything in place, and the script takes any failure of it, a version without
the command included, for a warning. So a node keeps three versions too, and only an update that ended
with the new version running removes any.

A product that drives daemons of its own is prepared by the installer between the policy and the
units: for `panel` the step `prepare_products` answers the mailer question of postfix, installs
`nginx`, `php-fpm` with the modules `curl`, `gd`, `intl`, `mbstring`, `mysql`, `xml` and `zip`,
`mariadb-server`, `mariadb-client`, `postfix`, `dovecot-core`, `dovecot-imapd`, `dovecot-lmtpd`,
`vsftpd` and `libpam-pwdfile` in one `apt-get install`,
creates the roots of the policy's `panel` section (`/var/www` and `/var/lib/keel-panel-acme`
root's with `0755`, `/var/lib/keel-panel-dumps` and `/var/lib/keel-panel-backups` root's with
`0711`, `/etc/ssl/keel` root's with `0700`, `/var/lib/keel-panel-transfer` keel's with `0700`, the
postfix maps, the dovecot passwd-file, the maildirs of the system user `vmail` and the vsftpd
user file and per-login directory), writes the `main.cf` keys, the dovecot drop-in in the 2.4
syntax of Debian 13, the PAM service `keel-panel-ftp` and a `vsftpd.conf` for guest users (the
previous one kept as `.orig`), checks each with the check the policy names, and enables and
restarts `nginx`, `mariadb`, `postfix`, `dovecot`, `vsftpd` and every `php*-fpm` unit, stopping
when one of them does not run. Then it runs `keel panel setup mail` of the release, which finds the mail
prepared and adds the signer with its package `rspamd`, or leaves it out where that mail goes through a filter
of the server; a refusal of that command does not stop the
installation, since the mail is received without it, and the report repeats that mail programs may be unable
to send and that the mail of the programs of the server goes unsigned, or says that it goes through a
filter of the server. The preparation is idempotent and lives in the installer rather
than in a hook of the release. For `dns` the same preparation is also the command `keel dns setup`,
and for the parts of `panel` it is `keel panel setup web`, `mail` and `ftp` ("Setups of products" below);
the agent installs MariaDB itself ("Installing and removing MariaDB" in [06-host.md](06-host.md)).

Installing a second product later is `keel product enable <id>` followed by the restart it requests;
the restart runs the same drain and pre-change logical dump as an update, and the new product's
modules migrate before the port opens. Enabling `panel` this way prepares none of its daemons; the
operator runs `keel panel setup web`, best before the restart, since `keel.service` may write the
transfer root only after one, and `mail` and `ftp`, or turns the components on in the panel
([deploy/README.md](../../deploy/README.md)). `uninstall.sh` leaves the packages of a product and
their configuration in place, but takes the signer of the mail out of postfix: `master.cf` reads files
of keel for it. It removes `cleanup_service_name=keel-cleanup` and the service `keel-cleanup`, reloads
postfix and then removes `keel-mail-filter.service`, `/etc/keel-mail-filter` and
`/var/lib/keel-mail-filter`; when `main.cf` or another service than `pickup` names `keel-cleanup`, it takes
nothing out of postfix. While `master.cf` names `keel-cleanup`, or when postfix is not reloaded, all
of them stay, the script says what is left, and a second run reloads postfix and removes them. The keys in `/var/lib/keel-panel-dkim` go with `--purge` alone, and
`rspamd.service` stays masked. It also removes the mail client of the browser: `91-keel-panel-webmail.conf` with a
restart of dovecot, `keel-webmail.service`, `keel-webmail-submit.socket` and `.service`, its configuration and
its directories; its state and its user go with `--purge`.

`uninstall.sh --purge` removes the installation together with its data. On a node the script starts with
`keel agent check --stage empty` and stops unless that says the node is empty; only `--with-machines` goes
past it. It leaves the databases of a node alone and tells the operator to remove the node in the panel.

The installer is `deploy/install.sh`, complete since M4, and `deploy/README.md` is its manual.
It is a bash script: `hack/release.py` embeds the public release key into it and publishes it at
the channel root, so `curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product
dns` reads the same file every release archive carries under `deploy/`, and a plain `sh` stops it
at once with one line naming bash. The signature is verified with `openssl` over the payload
bytes of the manifest, the same check `keel-release verify` makes, before anything is unpacked;
the archive is checked against the sha256 of the verified payload, and the signed manifest is kept
beside the installed version. Its flags: `--product <id>[,<id>]`, `--channel stable|beta`,
`--channel-url` (an `https://` address), `--insecure-rehearsal-channel` to admit an `http://`
address for a rehearsal channel, `--version` for a version of the channel instead of its head,
`--release-key` for a rehearsal channel, `--binary <path|url>`, an unsigned override for a build
that is not on the channel, `--listen` and `--yes`. When it reads the head of a channel the
installer also refuses a head that carries no `expires_at` or whose `expires_at` has passed, with
a message that names the expiry and says to try later or to use another channel; the manifest of
a `--version` never expires. The installer creates no administrator; it prints the setup
link the first start logs, and the page behind it calls `keel.setup.admin`.

Once the service is ready the installer writes the channel into the setting `update.channel` over
the control socket, so that the panel looks for updates where it came from: the one of `--channel`,
or `beta` when `--channel` is absent and `--binary` or `--version` gives a pre-release. It writes
nothing for `stable`, the default, and nothing over a value that is already stored. A failed write
is a warning with the command and leaves the installation in place.

Without `--listen` the installer writes `listen: "0.0.0.0:1500"`, so the panel opens over the
network as soon as the installation ends; the kernel's own default stays on the loopback address.
An installation on a server that answers on the loopback address alone looks broken to the person
who just made it, and the way in is guarded without that restriction: TLS from the first start, a
one-time setup link with a long key, the login limits of `auth` against guessing and the bounds on
connections ("Configuration" below). `--listen 127.0.0.1:1500` keeps the panel to the server,
reached through `ssh -L`. The report says when the panel is open on every address and how to close
it, and prints the `ssh -L` command when it listens on a loopback address.

The M4 acceptance test for this section is: on a clean Debian or Ubuntu,
`curl | bash -s -- --product dns` installs Keel with `dns` enabled, and no process except the
privileged unit runs as root; at M5 `keel product enable panel` on the same host yields one login
that sees both products ([../plan.md](../plan.md)).

### Setups of products

The programs a product drives are prepared on the server by a command of the product. Root runs it, or
a job of the agent does when somebody turns the component on ([06-host.md](06-host.md)):
`keel dns setup`, and `keel panel setup <part>` with the parts `web`, `mail`, `ftp` and `ssh`, the last one
only in a build with the feature `access` of `keel-panel`.
`keel vm setup` ([13-cluster.md](13-cluster.md#how-a-server-is-prepared-for-machines)) has flags of its own
and no `--turn-on`, and shares the lock, the rehearsal and the JSON.
`keel containers setup` ([15-containers.md](15-containers.md)) is older and has code of its own. What
such commands share is `keel::setup` (`crates/keel/src/setup.rs`), in the facade that every product
bundle depends on. A product gives it one function of steps; the module runs them.

| Key | Meaning |
|-----|---------|
| `--check` | says what would be changed and changes nothing; only a trial configuration is written to `/run` for the length of the check |
| `--json`, with `--check` alone | prints one line of JSON of at most 16 KiB to the standard output; remarks go to the standard error |
| `--turn-on` | also enables and starts the services that were switched off |

The JSON is `{ found, packages, changes, refusal }`: the packages of the setup that are installed,
those it would install, the lines the text form prints as "to do", and `null` or `{ key, detail }`.
With a refusal `packages` and `changes` are empty and the exit code is still 0; another code means that
the check itself broke, and 2 that the command line is not known.

- **Refusals come first.** Before the first change the module runs the same steps as a check, so
  whatever they refuse stops the setup while the server is untouched.
- **What is switched off stays off.** A service is enabled and started when this run installed its
  package or with `--turn-on`. A package that dpkg left unpacked or half configured was there before,
  so finishing it does not turn its service on. A caller that installs the packages itself, as the
  worker of the agent does, passes `--turn-on` when a person asked to turn the product on, to the
  check as well.
- **A running service** is reloaded or restarted when a file of it was written, and only then.
- **A start is looked at.** A service that was started or restarted and does not run half a second
  later is an error, since systemd reports the start of a simple service before the program has read
  its configuration or opened its port. A repeat starts a service that is `enabled` again.
- **A run that was cut short is made good.** Before a file is replaced, a package installed or a
  running service restarted, a mark for the service is made in `/run/keel-setup`, and it is removed when
  the service has taken the change or the file is put back; so a repeat reloads or starts what the
  earlier run did not get to, and starts what did not come back from the restart. A service that is not
  enabled is not started then.
- **Files of others.** A file is replaced by a rename, with its owner and mode kept, and only while it
  holds what the setup has read; a new one never takes the place of a file that appeared meanwhile.
  A directory that is there is left as it is; only the setups of the mail and of the web server give
  those that belong to keel alone their owner and mode back.
- Two setups never run at once: the second one ends with an error. Another program that is installing
  packages is waited for, up to five minutes.

`keel dns setup` installs `bind9`, `bind9-utils` and `bind9-dnsutils`, makes `/etc/bind/zones` and
`/etc/bind/keel`, an empty index `keel-dns-zones.conf` when there is none, and the include line in
`named.conf.local` when no file that `named.conf` includes has it. Then `named-checkconf -z` has to
pass, else `named.conf.local` is put back as it was. The service is `named.service`, and a change
reloads it. BIND counts as prepared in the lists of the panel when the index is there
([06-host.md](06-host.md)); whether it is included is known to `--check` alone.

| Refusal | When |
|---------|------|
| `not_debian` | there is no `apt-get` |
| `not_a_folder`, `not_plain` | something else is in the place of a directory or a file the setup has to write, a link in the place of a file included |
| `no_named_conf` | BIND is installed and `/etc/bind/named.conf` is missing |
| `own_named_conf` | `named.conf` does not include `named.conf.local`, not through other files either, so BIND would never see the zones |
| `named_check` | `named-checkconf -z` refuses the configuration as it is |
| `zones_refused` | it refuses the configuration with the index and one more zone behind it: a zone of the index is served already, or the configuration keeps its zones in views |
| `masked` | `named.service` has to start and is masked |

`keel panel setup mail` installs `postfix`, `dovecot-core`, `dovecot-imapd`, `dovecot-lmtpd` and
`rspamd`. After `apt-get update` and before the packages it looks once more at the version of dovecot
on offer, masks `rspamd.service` when rspamd is not installed, and answers the questions of postfix:
`Internet Site` with the name of `/etc/mailname`, or else of the host; where a `main.cf` was left by a
postfix that was removed, `No configuration`, which leaves that file as it is. Then it adds the system
user `vmail`, makes `/etc/postfix/keel`, `/etc/dovecot/keel` and `/var/lib/keel-panel-mail`, the three
empty maps with their `.db` files, the empty map of the senders and the empty passwd-file, each only when
it is missing, and writes these three files and those of the signer below. The three directories belong to keel, so one that is
there with another owner or mode gets the right ones; what is in it is not touched. The files:

- `/etc/dovecot/conf.d/90-keel-panel.conf`, which belongs to keel: other contents are replaced;
- `/etc/postfix/main.cf`, where the settings `virtual_mailbox_domains`, `virtual_mailbox_maps`,
  `virtual_alias_maps` and `virtual_transport` are added when they are not set, are empty or hold the
  default of postfix. A value that names the map of keel, alone or among others, is left as it is.
  `message_size_limit` becomes 50 MB when it is not set or holds the default of postfix and neither
  `mailbox_size_limit` nor `virtual_mailbox_limit` is set below that: postfix delivers nothing to a mailbox
  whose limit is smaller than that of a letter. 50 000 000 bytes lie below the default of both;
- `/etc/postfix/master.cf`, with the services for mail programs and those of the signer, both below.

Then `doveconf -n` and `postfix check` have to pass, `postconf` has to show the four settings, the three
services for mail programs and the two services of the signer, and `rspamadm configtest` has to accept the configuration of the signer,
else every file is put back as it was. A change of the first file restarts `dovecot.service`, one of
the second or of `master.cf` reloads `postfix.service`. The check of the setup asks `postconf -n`
instead of `postfix check`, since that one also writes to the spool of postfix.

| Refusal | When |
|---------|------|
| `not_debian`, `not_a_folder`, `not_plain`, `masked` | as above |
| `other_mail_server` | postfix is not installed and another package is the `mail-transport-agent` |
| `old_dovecot` | dovecot, the installed one or the one on offer, is older than 2.4 |
| `no_dovecot` | after the update of the package lists there is no `dovecot-core` in them; nothing is installed then. `--check` does not update the lists, so it passes when they do not name the package |
| `no_main_cf` | postfix is installed and `/etc/postfix/main.cf` is missing |
| `postfix_taken` | `main.cf` sets one of the four settings for somebody else's mailboxes, or `virtual_maps`, which the default of `virtual_alias_maps` reads; the refusal names them |
| `own_dovecot_conf` | the configuration of dovecot is not the one of its packages, or `dovecot.conf` does not include `conf.d/*.conf` |
| `system_mail` | dovecot was installed before keel and serves mail of the users of the server; the refusal names it |
| `postfix_check`, `dovecot_check` | postfix or dovecot refuses its configuration |
| `vmail_taken`, `mail_filter_taken`, `webmail_taken` | there is a user `vmail`, `keel-mail-filter` or `keel-webmail` with the number 0 or without a group of that name |
| `webmail` | the mail is set up and works, its client in the browser does not: dovecot refuses or does not start with `91-keel-panel-webmail.conf`, which is taken back then, or the unit of the client does not start. The only refusal that comes after the work and not before it |
| `own_milter` | `receive_override_options`, of `pickup` or of `main.cf`, holds `no_header_body_checks`, and there is no filter of the server (below): postfix would skip the rules that tell the signer who has sent a letter |
| `own_master_cf` | `/etc/postfix/master.cf` is missing or does not have exactly one service `pickup`; or the signer has to make way and something besides `pickup`, another service or `main.cf`, still names `keel-cleanup`, so its mail would be stuck without that service; the refusal names it |
| `mail_filter_check` | rspamd refuses the configuration of the signer |
| `policy`, `policy_layout` | `/etc/keel/agent.yaml` does not parse, or is laid out so that the class `mail_signing` cannot be added to it without a change of anything else |

The dovecot of Debian serves the mail of the users of the server out of the box, and
`90-keel-panel.conf` moves every mailbox to `~/Maildir`. So while that file is not there, whatever it
would hold, the setup looks whether dovecot has somebody to serve:

- `dovecot.conf`, `local.conf`, `conf.d/*.conf` and `conf.d/*.conf.ext` have to be unchanged files of the
  packages. `ucfq` tells, since ucf and not dpkg puts them there; a file it does not know counts as
  changed. The files decide and not the state of the package, so a configuration left by a dovecot that
  was removed counts as well.
- When keel did not bring dovecot, no user of `/etc/passwd` with a number from 1000 on, `nobody`
  aside, may have mail in `/var/mail/<name>` or a directory `~/mail`. `/var/log/apt/history.log`
  tells who brought it: apt writes the command there before it unpacks anything, and every
  installation by keel, of this command and of a job of the agent, carries
  `APT::Cmd::Pattern-Only=true`. The last entry that installs or removes `dovecot-core` decides. So
  a repeat after a run that failed or was killed is not refused, and a dovecot root installed after
  such a run is looked at like any other. Without an entry, after the log was rotated for instance,
  dovecot counts as somebody else's.

#### Sending from mail programs

The owner of a mailbox sends with the address of the mailbox and its password over 465 (TLS from the
start) or 587 (STARTTLS, without which nothing is taken). Port 25 stays as it was and takes no login. In
`master.cf` stand two services of keel for that, `submissions` and `submission`, and a third one for the client
of the browser, `keel-webmail` ("Letters from the browser" below). Everything about logins is set on
them and not in `main.cf`, and none lets a client speak for another with `XCLIENT` or `XFORWARD`.

- Dovecot checks the password over `/var/spool/postfix/private/keel-auth`, which only postfix reaches. The
  services run without chroot and take `permit_sasl_authenticated,reject` for the client, the relay, the
  sender and the recipient, whatever `main.cf` says about them.
- `/etc/postfix/keel/keel-panel-senders` says who sends from which address: a mailbox from its own address
  and its aliases. An address letters are forwarded to gives no right. The panel writes it with the other
  maps ([06-host.md](06-host.md)). A suspended mailbox is not in it, and that is what stops it: dovecot
  answers postfix that its password is right, and postfix does not look at `nologin`.
- Only mailboxes sign in, here and over IMAP. The package of Debian asks PAM about every name first, so the
  password of `root` could be tried through the mail. `90-keel-panel.conf` sets `skip = unauthenticated`
  for `passdb pam`, and the file of the package stays as it is. That is the `passdb pam` of the package
  alone: keel leaves a `passdb` with `driver = pam` that root wrote under another name. A file of
  `conf.d` with a later name that
  sets `skip = never` turns it on again.
- The map is not asked about a letter without a sender, so these services refuse the empty address. A
  receipt some mail programs send without one is refused with it.
- Postfix checks the address of the envelope, and the signer checks the header `From`, signs the letter and
  counts its recipients ("The letters of mail programs" below).
- `/etc/ssl/keel/keel-panel-mail.pem`, `0600` of root, holds a key and its certificate for `myhostname`.
  The setup makes a self-signed pair when the file is missing. Both services and dovecot read it. The setup
  asks `doveconf` what certificate dovecot would have without `90-keel-panel.conf`. When that is another
  one than that of the package, or the file `/etc/dovecot/private/dovecot.pem` was replaced, dovecot keeps
  it. A certificate root gives dovecot later takes effect after the next `keel panel setup mail`.
- `90-keel-panel.conf` also adds the login method `login` to `plain` and the folders Drafts, Sent, Junk,
  Trash and Archive, which every mail program finds by their use.

When `master.cf` has a service `submission`, `submissions` or `smtps`, or one on the ports 465 or 587,
that is not of keel, or when another program listens on one of these ports and the service of keel for it is
not in `master.cf`,
the setup adds none, takes out those of keel and says so with the key `own_submission`; `--check --json`
has it in `notes`. That is no refusal: the rest of the mail works and is finished. Postfix ends when it
cannot take a port of `master.cf`, so the ports are looked at before the file is written.

Beside a filter of the server ("The signer" below) it does the same with the key `own_filter`. keel runs no
signer there, so nobody would check `From` or count the recipients, and such a door stays shut. When root adds
the filter later, the next run takes the services out before anything else. They come back with the first run
after the filter is gone.

The setup leaves a mark in `/etc/postfix/keel`: `submission-ready` when the services are there, or
`own-submission` when keel adds none, for either reason. It removes the first before it changes anything they need and writes either one once postfix
has been reloaded. While there is neither, as after an update from a release without these services, the
panel shows the mail as unfinished and its button runs the setup. A letter that comes in the second in which
the setup restarts dovecot is put off by postfix, for about five minutes by itself, so the setup has postfix
try its queue again at once. `uninstall.sh` takes the services out together with the signer, since nobody
would check their letters after that; letters still arrive, and IMAP goes on.

#### The mailboxes in the browser

The owner of a mailbox reads it in the browser under `/webmail` of the address of the panel, with the address
of the mailbox and its password. The account of the panel plays no part in it. The page comes from
`keel-webmail`, a crate of its own repository that the feature `webmail` of `bin/keel` compiles in. Keel
embeds nothing of its pages: the crate serves them together with their Content-Security-Policy. It reads
mail and sends it.

- `keel-webmail.service` runs `keel panel webmail` as the user `keel-webmail`, without a network. It reads
  `/etc/keel-webmail/config.yaml`, keeps its state in `/var/lib/keel-webmail`, listens on
  `/run/keel-webmail/http.sock` and signs in to dovecot over `/run/keel-mail/imap.sock`. `/etc/tmpfiles.d`
  makes both directories at every boot: only the group `keel` enters the first and only the client the
  second.
- The body of a letter is foreign HTML. The client has it cleaned by a process of its own for each letter,
  `keel panel webmail clean-letter`, with a limit of its own on memory and time, so a letter that breaks the
  cleaner costs that letter and not the service. `OOMPolicy=continue` keeps the unit when the kernel kills such
  a process.
- `/etc/dovecot/conf.d/91-keel-panel-webmail.conf` adds the socket to `imap-login`. Every visitor comes to dovecot
  from the same place, so the file also closes the penalty of dovecot, with which an address waits longer after
  every wrong password, up to 15 seconds: one visitor would bring it on all. It raises
  `mail_max_userip_connections` of IMAP to 50 unless the server allows at least as much.
- The same file turns on `METADATA` of IMAP for the client alone and keeps its entries in
  `Maildir/dovecot-attributes` of the mailbox, of `vmail`. Dovecot limits neither their size nor their number, and
  they do not count towards the quota, so nobody else may write them: `imap_metadata` is off for every address, in
  four `remote` blocks, and the socket of the client has none. Each block is half of the addresses of IPv4 or IPv6,
  since dovecot takes `0.0.0.0/0` for no condition at all. At 143 and 993 `GETMETADATA` and `SETMETADATA` are
  answered `NO`. The client writes two entries into a mailbox, of 32 KB at most each. It is the place for what
  belongs to the owner and not to a browser: the settings of the mailbox, and the further mailboxes its owner
  reads, with their passwords sealed under the password of this one. A backup takes the file with the letters,
  and with it `dovecot-uidlist` beside it, by whose number of INBOX dovecot finds the entries. With the client
  turned off nobody reads them, and they are there when it is back.
- `senders_map` of `config.yaml` names `/etc/postfix/keel/keel-panel-senders`, from which the client tells a person
  the further addresses of a mailbox. It reads the file anew after 30 seconds and cannot change it. The
  signer reads the same file as a user of its own, and postfix as root, so it has the rights `0644` the other maps
  beside it have. The client refuses an address that is not in it, and postfix and the signer refuse it after
  that, so a wrong map in the client gives nobody an address.
- While the client is on, no port of the mail has that penalty: 143 and 993 of IMAP, and 465 and 587, whose
  passwords dovecot checks for postfix. What is left there is `auth_failure_delay`, by default 2 seconds before
  each refusal; it does not grow, and nothing counts the tries of an address. At `/webmail` the client counts
  them itself, by the address of the visitor and by the mailbox. To have the penalty back, turn the client off
  as below.
- dovecot leaves the socket of that penalty, `/run/dovecot/anvil-auth-penalty`, behind when it stops. Nobody
  listens on it then, and a login process that finds it tries it for five seconds, in which nobody signs in.
  So the setup removes it before the restart it makes for that file, and only then.
- dovecot does not start while `/run/keel-mail` is missing. So the setup makes the directories before it
  restarts dovecot, and the uninstaller takes the file away before the directories.
- The setup restarts dovecot for this file, together with what else has changed, and only once. When dovecot
  refuses it or does not start with it, the setup takes the file back, starts dovecot without it, finishes the
  rest of the mail and ends with the refusal `webmail`.
- `/etc/keel-webmail/ready` is the mark the setup writes once the client runs, and after it one of `sends` and
  `reads-only`, which tell whether the client sends, and then `keeps-entries`, which tells that dovecot keeps the
  entries of a mailbox and the client knows the map of the senders. Without `ready`, without either of the two or
  without the last one the row Mail of the components is unfinished, as after an update from a release without
  the client, from one whose client only read or from one whose client knew one mailbox and no settings, and its
  button runs the setup. Until then nothing of the mail has changed: dovecot runs as before, and without the
  client with its penalty, while `/webmail` answers `503`.
- A client that was set up before `keeps-entries` goes on after the update: sessions last, and letters are read,
  written and sent, each from the address of its mailbox. What the page of the client does not ask for yet has no
  place on such a server: `/webmail/api/mailboxes` names the one mailbox and says that the ring is `unavailable`,
  and the settings of a mailbox answer `503`. Finishing Mail restarts dovecot once, and then the client. It writes
  `91-keel-panel-webmail.conf` and `config.yaml` anew and neither `main.cf` nor `master.cf`, as long as the
  services of keel in the second are those of this release.
- The client refuses a setting it does not know. So after a return to a release before `senders_map` it ends over
  and over and `/webmail` answers `503`, while the rest of the mail goes on, until `keel panel setup mail` of that
  release writes `config.yaml` anew. That setup does not know `keeps-entries` and leaves it. After the next
  update run `keel panel setup mail` once more, since the row Mail does not ask for it then.
- A person who opens `/webmail` then, or while the client is stopped, reads in English or Russian that mail in
  the browser is not turned on or does not answer, that an administrator turns it on under Installation,
  Components, Mail server, Turn on, and that for mail already turned on, which has no such button, the
  administrator looks at the `keel-webmail` service. The two pages are `products/panel/src/webmail/off.*.html` and quote the captions of that row
  by hand, so a change of a caption changes them too.
- While the client is stopped, `/webmail` answers `503`, and the panel, IMAP and the sending go on. To turn it
  off for good, run `systemctl disable --now keel-webmail.service` and then `keel panel setup mail`. The setup
  takes the file of dovecot away, restarts dovecot, which brings its penalty back, and leaves
  `/etc/keel-webmail/turned-off` in place of the other marks. It stops the socket the client sent over and
  removes its units. It does not enable the unit again, neither with `--turn-on`
  and the button of the panel nor after a run that was cut short: `/etc/keel-webmail/was-on` tells it that the unit
  was enabled once, so a disabled one is the choice of root. A masked unit counts as turned off too, but an
  update writes the units of keel anew and a mask is gone with that. `systemctl enable keel-webmail.service` and
  the setup after it bring the client back.
- An update restarts a client that runs ("Updates" below). After a return to a release without the client the
  unit ends with the status 2 and is not started again (`RestartPreventExitStatus=2`), while the mail goes on;
  once a release with the client is back, a reboot or `systemctl start keel-webmail.service` starts it.
- The return alone leaves the file of dovecot in place, so its penalty stays away and nobody counts the tries.
  Run `keel panel setup mail` after it: without the client the setup takes the file and the marks away and
  restarts dovecot. In a later release with the client the row Mail is then unfinished, and its button brings
  the client back.

How the requests reach it is in "A path of another service" below.

##### Letters from the browser

The client hands a letter to postfix as a mail program does, with the address of the mailbox and its password,
and gets the same answers. What differs is the way, since it has no network:

- The service `keel-webmail` of `master.cf` listens on `/var/spool/postfix/private/keel-webmail` and has the
  options of `submission`, the signer and the count of recipients included ("The letters of mail programs"
  below). It has no TLS, as nothing of it leaves the server. Postfix takes whoever comes over a unix socket for
  `127.0.0.1`, so the service does not hold them to a number of connections of one address, and no setting of
  `main.cf` for `127.0.0.1` hides the login from them.
- Postfix gives every socket of its own the rights `0666` and guards them by their directory, `0700` of
  `postfix`. Who enters it reaches `cleanup` and the check of passwords as well, so the client does not.
  `keel-webmail-submit.socket` of systemd listens on `/run/keel-mail/submit.sock`, `0600` of `keel-webmail`, and
  starts `keel-webmail-submit.service`: `systemd-socket-proxyd` as the user `postfix`, without a network, which
  passes bytes on and ends after a minute without a connection. It opens the socket of postfix anew for each
  connection, so the client sends on after a restart of postfix.
- The setup writes both units itself, and no release lays them out. `smtp_socket` in
  `/etc/keel-webmail/config.yaml` tells the client where to send, and it shows no button for that without the line.
- Beside another submission or a filter of the server keel has none of the three services. Then the setup leaves
  the line out, takes the socket and its units away, and the client only reads.
- To leave the mailboxes in the browser without sending, run `systemctl disable --now keel-webmail-submit.socket`
  and then `keel panel setup mail`. The client then only reads, and mail programs send on. The setup keeps both
  units up to date and does not enable the socket again, which `/etc/keel-webmail/was-sending` tells it, as
  `was-on` does for the client; a masked socket counts as turned off too. `systemctl enable
  keel-webmail-submit.socket` and the setup after it bring the sending back. A masked socket first needs
  `systemctl unmask keel-webmail-submit.socket` and `keel panel setup mail`, which writes the units anew, and
  only then the enabling and the setup once more.
- The client keeps an attached file in `/var/lib/keel-webmail` while the letter is written. It comes in pieces of
  512 KiB, up to 35 000 000 bytes for a letter, which fit into the 50 MB postfix takes. The numbers of sent
  letters stay there for 24 hours, so a request that is repeated sends nothing twice.

#### The signer

The signer puts a DKIM signature on the letters the programs of the server hand to `sendmail`: PHP,
cron, scripts. It is a second rspamd beside the one of the distribution, which stays off: the unit
`keel-mail-filter.service` of the user `keel-mail-filter`, without a network and without capabilities,
reads `/etc/keel-mail-filter/rspamd.conf`, runs the DKIM module and nothing else and listens on
`/run/keel-mail-filter/milter.sock`. An rspamd that was on the server before is neither masked nor
stopped, and its configuration is not touched.

- In `master.cf` the service `pickup` gets `-o cleanup_service_name=keel-cleanup`, and at the end of the
  file comes the service `keel-cleanup`, a second `cleanup` that asks the signer. Mail that comes over
  SMTP goes through the service `cleanup` as before. The rest of the file stays as it is.
- `keel-cleanup` reads `/etc/keel-mail-filter/origin` as its `header_checks`. The rules drop
  every header `X-Keel-Origin` a program has written and add one with the number of the user postfix
  names on the first line of its own `Received`; what a letter manages to append to that header stands on
  the lines after it and is not read. `sign.lua` reads it and lets the domain of `From` be signed
  only when `/var/lib/keel-panel-dkim/signers` names that user for that domain.
  The file is root's and lies outside the `file_roots` of the policy, so the panel cannot rewrite it.
  `mime_header_checks` and `nested_header_checks` are written out empty: by default postfix takes
  `header_checks` for them, and an attached letter would be changed.
- The signer does not work beside a filter or checks of root for that mail, since `keel-cleanup` would
  pass them by. That mail goes through a filter of the server when `main.cf` sets `non_smtpd_milters`,
  `cleanup_service_name`, `header_checks`, or `mime_header_checks` or `nested_header_checks` to something
  else than `$header_checks`, or when in `master.cf` the service `pickup` names another cleanup service or
  such checks or the service `cleanup` has options of its own. There the setup prepares postfix and
  dovecot, says which setting it is, wires nothing and ends well: root has decided how that mail goes, and
  there is nothing to put right. The user, the files and the key of the signer are not made, its unit is
  neither written nor started, and `agent.yaml` stays as it is. The package `rspamd` is installed all the same, since it is one of the parts
  of `mail`; its service is masked as above. keel does not know what that filter does and says no more than
  that the mail goes through it and that keel does not sign it.
- What is not such a filter stays a refusal. `no_header_body_checks` alone filters nothing and only blinds
  the signer, so it is named and left to root; a `master.cf` that is missing or has no single `pickup` does
  not tell how that mail goes, with a filter or without one.
- When root adds a filter after the signer, the next `keel panel setup mail` takes the option of `pickup`
  and the service `keel-cleanup` out of `master.cf`, leaves the rest of the file as it is, reloads postfix,
  disables and stops `keel-mail-filter.service` and goes on as on a server that had the filter before. The
  user, the files and the keys of the signer stay; once the filter is gone, the setup enables and starts the
  unit again. This comes before everything else, so it also
  happens when the setup then refuses for another reason. After `no_header_body_checks` it does the same
  and refuses with `own_milter`. Until the setup runs again, that mail still goes past the filter.
- When the signer does not answer, postfix sends the letter as it is; a signer that hangs costs a letter
  about ten seconds. A process of the signer that hangs is killed and replaced by its main process in
  about half a minute.
  When the signer cannot tell who sent a letter, it leaves the letter unsigned. The setup makes no keys of domains: while there is no
  `signers`, every letter goes unsigned. The panel makes them and writes the table by itself within a few
  minutes ([06-host.md](06-host.md#what-the-panel-signs)).
- `/etc/keel/mail-keys.key`, `0600` of root, is the key that seals the private keys of the domains. It is
  made once, from 32 bytes of the generator of the kernel, and never written again. A backup of the panel
  leaves it out and says so ("Backup and restore").
- `/etc/keel/agent.yaml` gets the class `mail_signing` of the product `panel` when it does not have it
  ([06-host.md](06-host.md)); then `keel-privileged.service` is restarted.

##### The letters of mail programs

The services `submissions`, `submission` and `keel-webmail` ask the same signer over the same socket. The first
two call themselves `keel-submit` and the third `keel-webmail`: a release without the client takes another
service that says `keel-submit` for one of somebody else and would sign nothing after a return to it. `sign.lua` goes by the name of the service and by the user who has signed in; it does not
read `X-Keel-Origin` there, and a letter of a program of the server is judged as before.

- A letter needs exactly one header `From` with one address, and `keel-panel-senders` has to name the mailbox
  that signed in for that very address: the mailbox itself or an alias, also with a tag after a `+`. A
  neighbour in the same domain is somebody else. `Sender` and `Resent-From` may be left out; when one is
  there, it is held to the same rule. Any other letter is refused with `554 5.7.1` and the text
  "The letter must have one From with one address, and that address must belong to the mailbox that has
  signed in, as must those of Sender and Resent-From". The code is the one rspamd gives every refusal. The
  signer reads the map again within about five seconds, so a mailbox that was suspended sends no more on a
  connection it has open either.
- `sign.lua` reads these headers itself and takes only what every mail program reads the same way: the
  address alone, or words and quoted strings of RFC 5322 before one address in angle brackets. Comments,
  lists, groups, quoted or literal addresses, control characters, broken UTF-8, more than 2000 bytes, and an
  escape in a quoted name that also holds `<`, `>` or `@` are refused. rspamd, which drops comments in a way
  of its own, has to find the same address in `From`. Otherwise the signer would check one address and the
  reader would see another.
- A letter that passes is signed with the key of its domain when `signers` has the row `box:<domain>`. While
  the domain has no key that signs, the letter leaves unsigned, as one of a site does.
- A mailbox sends to `hosting.mail.hourly_limit` recipients an hour, 200 by default and 1 to 100 000. Every
  recipient of a letter counts, in an hour that slides by the minute, so a full limit frees up bit by bit and
  not at once. A letter that does not fit is put off with `451 4.7.1` and "This mailbox has reached its limit
  of 200 recipients an hour, try again later", and does not count. The mail program shows that text. The
  signer then writes the mailbox into `/var/lib/keel-mail-filter/limited`, and the panel raises the problem
  `hosting.mail.mailbox.limited` within about a minute; it goes away an hour after the last such letter.
- The count is in the memory of the signer. One process does all the work (`count = 1`), so there is one
  count, and it starts from zero when the signer is restarted. That gives somebody with a stolen password at
  most another 200 recipients and needs no database beside the mail.
- rspamd passes over a recipient it cannot read, which postfix would take and the count would miss. So
  `smtpd_command_filter` of both services lets through only an address both read, by the table
  `/etc/keel-mail-filter/recipients`. An address without angle brackets, as old scanners send it, gets them
  there. Any other form, an address with an IP number in square brackets among them, is refused with
  `501 5.1.3`.
- A letter without a `From` from the server itself gets one from postfix, the address of the envelope, which
  is checked already. From anywhere else it is refused like a letter with a wrong one.
- Postfix hands a header to the signer only up to its first zero byte and keeps the rest in the letter. So
  both services use a cleanup service of their own, `keel-submit-cleanup`, which refuses a letter with a zero
  byte anywhere in it (`message_reject_characters`). It also turns a lone carriage return into a space
  (`cleanup_replace_stray_cr_lf`), whatever `main.cf` says, or the signer would check a header only up to it.
- The services write out every setting of `main.cf` that would lead a letter past the signer or hide from it
  who has signed in: `receive_override_options`, `smtpd_milter_maps` and `smtpd_proxy_filter` are empty, and
  `milter_connect_macros` and `milter_mail_macros` are those of Postfix. A filter root has for port 25 in
  `smtpd_milters` or `smtpd_proxy_filter` does not see these letters.
- Here the signer is not optional: without it nobody checks `From` and nobody counts
  (`default_action=tempfail`). While it is stopped, both services answer a login with
  `454 4.3.0 Try again later` and a letter on a connection that is open already with `451 4.7.1`, and the mail
  program keeps the letter.
  The mail of the programs of the server goes on without a signature, as told above.

Beside a filter of the server keel runs no signer, and there are no such services ("Sending from mail
programs" above).

Dovecot and postfix are started and reloaded before the signer, so a signer that does not start leaves
the mail of the programs of the server working. The last thing the setup writes is a mark of root, and before it changes a file of the
signer or takes the signer out of `master.cf` it removes the one that no longer holds. `own-filter` goes as
soon as a run finds no filter, also when that run then refuses, so the panel does not show such a mail as
finished. There is one of two:

- `/etc/keel-mail-filter/ready`: the signer is set up. A later run without `--turn-on` does not start it
  when root has stopped it.
- `/etc/keel-mail-filter/own-filter`: the mail goes through a filter of the server and keel wires nothing.
  The panel says so in the row Mail. This mark never stands for a signer: it says that nobody signs, and
  nothing is signed because of it.

While there is neither, the panel shows the mail as unfinished, and the next run starts the signer as one
that is new. Nobody watches the configuration of postfix between two runs. When root has removed the
filter, `keel panel setup mail`, run by root, removes `own-filter` and wires the signer; the panel offers no
button for it, since the mail is finished there.

`keel panel setup ftp` installs `vsftpd` and `libpam-pwdfile` and makes `/etc/vsftpd`, in it `keel` and
`keel-users` with mode `0700`, and an empty `keel/keel-panel-passwd` with mode `0600` when there is none.
It writes the PAM service `/etc/pam.d/keel-panel-ftp` and a `/etc/vsftpd.conf` for virtual users; the file
of the package is kept as `/etc/vsftpd.conf.orig` unless that name is taken. The texts are those of the
installer, so a server the installer prepared has nothing to change. `vsftpd -v` parses the
configuration from `/run` before the first file is written. The service is `vsftpd.service`; a change
restarts it, which ends open FTP sessions.

The file of the package is told by its digest among the `Conffiles` of `dpkg-query`. A file of keel to
which root has added other keys, such as a range of passive ports, still counts as the one of keel and is
not written: it is read as vsftpd reads it, every setting of keel has to be there, none of them may have
another value anywhere in the file, and `chroot_list_enable` and `passwd_chroot_enable`, which turn the
chroot around, have to be absent or `NO`. Any other content is refused.

| Refusal | When |
|---------|------|
| `not_debian`, `not_a_folder`, `not_plain`, `masked` | as above, for `vsftpd.service` and the files of this setup |
| `own_vsftpd_conf` | `/etc/vsftpd.conf` is neither the file of the package nor the one of keel, with or without added keys |
| `own_pam_service` | `/etc/pam.d/keel-panel-ftp` is there with another content |
| `vsftpd_check` | vsftpd refuses the file that is there or the one keel would write |

`keel panel setup web` installs `nginx`, and `php-fpm` with the modules `curl`, `gd`, `intl`, `mbstring`,
`mysql`, `xml` and `zip`. Where PHP-FPM 8.2, 8.3 or 8.4 is installed it is taken as it is: neither
`php-fpm` nor a missing module is added, and only one of these packages that dpkg left unfinished is
finished. It makes the directories the installer makes, `/var/www`, `/var/lib/keel-panel-acme`,
`/var/lib/keel-panel-dumps`, `/var/lib/keel-panel-backups`, `/etc/ssl/keel` and
`/var/lib/keel-panel-transfer`, and the drop-in `keel.service.d/keel-panel.conf` with the
`ReadWritePaths` of the last one. systemd is told to read its units again when the drop-in was written,
or when it waits for that and does not know the path yet. `keel.service` itself is not restarted by the
command, for it follows the job: the path is writable after its next restart. When the panel turned the
web server on, it queues that restart itself once the component is on, unless it can write the path
already ([05-modules.md](05-modules.md)); after the command alone it is up to root. No file of nginx or
PHP is written. The services are `nginx.service` and those of the installed PHP-FPM.

A server counts as prepared when both the drop-in and `/etc/ssl/keel` are there. The installer and this
setup make both, the manual way to the transfer root in [deploy/README.md](../../deploy/README.md) only
the drop-in, so nginx is looked at after it as on any other server.

| Refusal | When |
|---------|------|
| `not_debian` | a package is missing and the server is not Debian 13; there is no `apt-get` |
| `not_a_folder`, `not_plain`, `masked` | as above, for the files and services of this setup |
| `port_taken` | a program other than the running `nginx.service` of the package `nginx` listens on port 80 or 443, by `ss`; the refusal names it. Not looked at on a prepared server that has the package, where a proxy may stand in front of nginx |
| `php_version` | no PHP-FPM 8.2, 8.3 or 8.4 is installed, and `php-fpm` is installed with another version or would bring one, by `apt-cache`, as with packages of another source. Asked again after `apt-get update`, before the packages |
| `own_nginx_conf` | `nginx.conf`, a `conf.d/*.conf` or a file of `sites-enabled` is not a file of the packages of nginx, by its digest among their `Conffiles`, and its name does not begin with `keel-`. Not looked at on a prepared server, where settings root added since are his |
| `nginx_check` | nginx is installed and `nginx -t` refuses the configuration |
| `own_drop_in` | the drop-in is there and does not name `/var/lib/keel-panel-transfer` |

`keel panel setup ssh` makes `sshd` let the accounts of the sites in by the keys in
`/var/lib/keel-access/keys` alone. Before it a key an account put into its own `~/.ssh` opens the ports of
the server to it, also when its shell is `nologin`. The accounts of the sites are those of `/etc/passwd`
with a number of `uid_range`; they become the members of the group `keel-panel-clients`, and those that keep
a shell of `keel-panel-shell` too. The rules are one file, `/etc/ssh/sshd_config.d/keel-panel-access.conf`,
with a `Match` for each group. Nobody else's login may change, and this is what the steps are for:

1. Everything that may refuse comes first, while nothing is changed. The setup asks `sshd -T -C`, for a copy
   of the files of sshd without the rules and for one with them, how it treats root, every member of a group of
   administrators and every account outside `uid_range` with a shell: once for a usual connection and once more
   for each `Match` by an address, a host or a port, with a connection that `Match` takes. The answers have to
   be the same byte for byte, and an account of the sites has to get every value of the file, whatever stands
   before it. A check asks the same.

   Then come the addresses. sshd closes all of them when it reads its files again and opens those the files
   name, so each address `ss` shows the process of `ssh.service` listen on has to be there: the same one, or
   `0.0.0.0` or `[::]` with its port. For a restart (step 4) every address of the files must also be free, by
   `ss`, and one of this server, for sshd would not come up otherwise. When the setup has nothing for sshd to
   read, an address that would close is a warning and no refusal, for this run closes nothing. A server without
   `ss` is refused before the first change and told to install `iproute2`: nothing else says where sshd listens.

   And root comes last. A setup that runs in a session of root over SSH, by `loginuid` and `SSH_CONNECTION`, is
   refused when the files keep root out of the connection of that session, by `permitrootlogin no` or by
   `AllowUsers`, `DenyUsers`, `AllowGroups` or `DenyGroups`: sshd may not have read that since it let root in, and
   then nobody could come back the same way. A pattern of a host the setup cannot tell counts as against root. An
   administrator who means it logs in as another user and runs the setup with `sudo`.
2. The groups, their members and the directories `/var/lib/keel-access`, `keys` and `roots` are made; sshd
   does not know of them yet.
3. The file is put in place, and `sshd -t` and the questions of step 1 are asked once more, of the files
   themselves now. If the answers differ, the file is put back as it was.
4. sshd reads its files again, all of them: what an administrator has changed there and has not put in force
   takes effect with it, and the command says so, together with what the files give root: `permitrootlogin`,
   `passwordauthentication` and the four lists. Then it has to run and to greet at every address where it
   greeted before. `0.0.0.0` and `[::]` are asked over the loopback, and `::1` of a server without IPv6 is
   silent before and is not waited for. If one is silent now, the rules are taken away and sshd reads its files
   without them or is started, but never while an sshd still answers there: the start would fail on the port and
   take `/run/sshd` away from the one that works. How it reads them depends on what started it:

   | sshd was started by | The setup runs | Because |
   |---------------------|----------------|---------|
   | `ssh.service` | `systemctl reload ssh.service` | the open sessions are processes of their own |
   | `ssh.socket`, which is active | `systemctl stop ssh.service` | such an sshd ends at a reload; the next connection starts a new one. The addresses are those systemd holds, and sshd may hold no other |
   | `ssh.socket`, which has been switched off since | `systemctl restart ssh.service` | the same, and nothing else would start it |

   The last two are done with `KillMode=process` alone, which leaves the sessions open. While nobody has come
   through the socket yet, the setup connects first: there is no `/run/sshd` before, and sshd does not check
   its files without it. A listening socket of sshd that was made outside the control group of `ssh.service`
   tells that sshd is of the socket, which `ss` shows.
5. The class `access` is added to `agent.yaml` ([06-host.md](06-host.md)), last. So a file without the class,
   or with the mark that sshd has yet to read it, is of a setup that was cut short, and a repeat ends it.
6. A session that is open already keeps its former access, the ports it forwards too, until it ends, and the
   setup ends none. It names the accounts of the sites that have a process of sshd and the command that ends
   their sessions.

A repeat that is refused leaves the rules that are in place, unless they are what is wrong: when they change how
sshd treats somebody else, or sshd does not accept them, they are taken away and the refusal says so. When sshd
could not read its files without them safely, by the addresses or by root of step 1, they stay for now, and the
same refusal says why. The file is of keel to the last byte: with a line of somebody else in it the setup
refuses and leaves it, and with another owner or mode it goes back to root and `0644`. A release that words the
rules differently names the old text in `EARLIER_TEXTS` of `setup/ssh.rs`, or the setup would take the file of
the release before it for a changed one. `deploy/uninstall.sh` knows the file by its sum, and
`ACCESS_RULES_SUMS` there gets the sum of the new text and keeps the old ones.

An account of the sites with a shell is not decided about without an answer: `--keep-shell all`, `none` or
the names, which join those that have kept theirs already. The command names who gets, keeps and loses a
shell. A setup that ended remembers the answer, and the next one asks only about an account that came after
it. Such an account is not in the group until the command runs again.

A person may have got a number of `uid_range` before keel came. An account there that belongs to a group of
administrators, that has a shell and a home the panel does not give, or of which `sudo -l -U` says anything
but that it may not run sudo, stops the setup.

| Refusal | When |
|---------|------|
| `not_debian`, `not_a_folder`, `not_plain`, `policy`, `policy_layout` | as above, for the files of this setup |
| `no_uid_range`, `section` | `agent.yaml` names no `uid_range`; its class `access` is not `{ shell: allow }` or `{ shell: refuse }` |
| `shells_undecided`, `shell_refused`, `unknown_accounts` | accounts of the sites have a shell and there is no answer; the answer leaves a shell while the class says `refuse`; it names somebody who is not such an account |
| `administrator_in_range`, `foreign_member` | an account of the sites may be a person who administers the server, see above; somebody else belongs to a group of keel |
| `odd_name` | an account sshd would have to be asked about has a comma, a space or a leading dash in its name |
| `sshd_check` | `sshd` refuses its files, before the setup or with the file of keel |
| `ssh_stopped` | neither `ssh.service` nor `ssh.socket` runs, and the setup does not start what root has stopped; or sshd runs and `ssh.service` does not know of it, and then the refusal warns against a start |
| `ssh_ports` | sshd would not listen everywhere it does now after it has read its files, or `ss` does not show where it listens or is not there; before a restart also: an address of the files is held by another program or is not of this server. The refusal names the address and what to do |
| `ssh_silent` | sshd greets nowhere before the setup, or is silent at an address where it greeted before it was made to read its files; the refusal says whether it does without the rules |
| `ssh_root` | the setup runs in a session of root over SSH, and the files keep root out of it, or may do so, and sshd would read that now. The refusal names the lines |
| `own_drop_in` | the file of the rules has other content than keel gave it |
| `sshd_options`, `sshd_unread` | the command line of `ssh.service`, or a variable it takes from `Environment` or `EnvironmentFile`, has `-f`, `-o` or `-p`; an `Include` or a `Match` is worded so that the setup cannot tell what it takes. The refusal names the line |
| `no_include` | `sshd_config` does not include `sshd_config.d/*.conf` outside every `Match` |
| `ssh_socket` | `ssh.socket` has started sshd and `KillMode` of `ssh.service` is not `process`, so a stop would end the open sessions |
| `ssh_closed` | `AllowUsers`, `AllowGroups`, `DenyUsers` or `DenyGroups` keeps out every account of the sites, or a `Match` before the file of keel gives one of them another value. The setup leaves these lines to root and names the first one |
| `ssh_changes_others` | the file of keel would change what sshd says about somebody else |

`hack/access-stand/run.sh ssh` proves this against the sshd of Debian 12 and 13.

## TLS

Keel listens on TLS from its very first start. The session cookie carries the `__Host-Http-` prefix
([10-contracts.md](10-contracts.md)), and a browser does not store such a cookie for a plain HTTP
origin — a first visit over plain HTTP by IP address would leave the operator unable to log in.
There is no plain listener and no second port, which would be one more thing to open and to explain:
the TLS port itself answers a plain request with a redirect to `https://` and never with a page, so
nobody sees a login page whose cookie the browser would refuse. The pair is the one `tls.cert` and
`tls.key` name in `config.yaml`, or the one the binary generates at first start under
`<data_dir>/tls` (`cert.pem`, `key.pem` with mode `0600` in a `0700` directory) with rcgen: an ECDSA
P-256 key and a certificate valid for ten years whose subject alternative names are the host name,
`localhost`, `127.0.0.1`, `::1`, the addresses the host name resolves to and the listen address when
it is neither unspecified nor loopback; a browser reaching the host by another address gets a name
warning. Each file is written to a temporary name and renamed into place, so a reader polling
`/readyz` never sees a partial file. A pair under the data directory that does not parse is
replaced; an operator's pair that does not parse, or one file of it without the other, fails the
start naming the file. The certificate's SHA-256 fingerprint is logged at every start, so the
operator accepting the certificate in a browser knows it is the right one. The operator can supply a
certificate and key; requesting one through ACME with a button in the settings, and the problem a
certificate about to expire raises ([05-modules.md](05-modules.md)), are left to a later
milestone the plan names when it schedules them. Until then a non-empty `tls.acme` fails the
start with `keel.error.acme_unsupported`. The ACME client of M5, `instant-acme` in `hosting-ssl`,
issues the certificates of the sites `panel` serves over HTTP-01, from the directory the setting
`hosting.certificate.directory` names (Let's Encrypt production by default, staging or a private
directory by URL, with `directory_ca` of the config section `hosting_certificate` as the trust
anchor of a private one); the installation's own listener does not use it yet.

Between installations the certificate is not the identity: a link pins the neighbour's instance
key, proven by a signed challenge ([07-ecosystem.md](07-ecosystem.md)). The clients of the
installation, the outgoing calls of `peers` and `keel-client` with `Trust::System` in `dns-peer`,
verify a neighbour's certificate by the trust store of the operating system, so two installations
with self-signed certificates each add the other's `<data_dir>/tls/cert.pem` to that store and
reach each other under an address their certificates name, the address of `--listen` for a
generated one; pinning the certificate of a neighbour in its link is left to a later milestone, and
`keel-client` already offers `Trust::Pinned` for it. A link's webhook subscription and the hook
address pairing accepts obey the setting `webhook.private_targets`, so two installations on one
private network turn it on for the side that delivers. `hack/peers-e2e.sh target/debug/keel`, a
step of the job `browser` after the browser suite, proves the "Done when" of M6 on two binaries,
`dns` alone and `panel` alone, each on a database, a `data_dir`, a port and a host agent of its own,
paired by code over the CLI; they reach each other through two relays on plain HTTP, one in each
direction, since neither trusts the other's self-signed certificate, the public address of the
panel, which pairing sends, being its relay, and a relay records each request with the prefix of
its bearer credential, never the value. The relay in front of the panel forwards the first
delivery and answers the dns side `500` in place of the panel's answer, so the dns side reads the
delivery failed and `webhook.delivery.retry` sends it again under a later signature, which the
panel answers as a duplicate; the specs tagged `@peers` of `frontend/e2e/` run against the two
installations alone. `hack/peers-vm.sh` is the operator's proof on two machines, its steps
alternating between them: each is installed with `--listen <address>:1500` and trusts the other's
certificate through the system trust store with `trust`, and with no relay between them the repeat
is a delivery marked failed in the database and sent again by `webhook.delivery.retry`, the
one-time URL is opened by hand in a browser, and the dns machine waits for the delivery of
`svc.service.opened` before `peer.delete`, since the subscription of a link goes with it and takes
the deliveries not yet sent along.

`trusted_proxies` makes the installation usable behind a reverse proxy: a list of CIDRs (a bare
address standing for its `/32` or `/128`, a bad entry failing the start naming it). When the
peer address lies inside one of them, the client address is the rightmost `X-Forwarded-For` entry
that is not itself a trusted proxy, an IPv4 address being recognised also when it comes mapped into
IPv6, as it does to a listener on `[::]`, and the authority for the brand patch, `/boot` and the
`Origin` comparison of the cross-site check comes from `X-Forwarded-Host` when it is a single
`host[:port]`; the peer address and the `Host` header, or the `:authority` of HTTP/2 when there is no
`Host`, stand otherwise, an entry of `X-Forwarded-For` that is not a bare IP address leaves the peer
address, and a malformed header is logged at debug level. The IP rules, the lockout and the audit record follow through the
client address the transport resolved. The `arrival` of a request (the authentication seam in
[05-modules.md](05-modules.md)) reads the same headers from the same peers alone, but takes the very last
entry of `X-Forwarded-For`, a trusted proxy too, since it answers who connected to the site and not
who the client is, and the port of the site from `Origin` when it names the host of that authority,
else from the authority, else 443. A proxy may speak HTTP/1.1 or HTTP/2 to the installation: a
WebSocket passes over either, over HTTP/2 as an extended `CONNECT` ("Byte streams" in
[10-contracts.md](10-contracts.md)).

**A path of another service.** `Runtime::mount(&'static Mount)` gives a path of the installation to a service
that listens on a unix socket of the same host. `Mount` names the `path`, the `socket`, the `cookies` that
belong to the service, the `body_limit` of a request and the `off_pages` the kernel shows while the service is
off. `keel_panel::WEBMAIL` is the only one, for `/webmail`. The shell never answers under such a path, whether
the service runs or not.

- The path and the query go on as they came. `GET`, `HEAD` and `POST` pass, anything else is a `405`.
- The service gets one `Host` and one `X-Real-IP`. Both follow the rules above, so behind a trusted proxy they
  are the name and the address of the visitor. A request without a single valid name or without an address is a
  `400`. The name goes into a policy, so it is letters, digits, dots and dashes with a port or without one,
  an IPv4 address included; an IPv6 address in brackets, which no policy can hold, is a `421`. What the browser
  sent as `X-Real-IP`, `Forwarded`, `X-Forwarded-*`, `Authorization`, `Upgrade` or a header of the connection is
  dropped.
- Before a byte is sent the kernel looks who listens. The service owns the directory of its socket and can put
  anything in its place, also a link to a socket of keel that takes commands from the user `keel`. So the
  process behind the socket, as `SO_PEERCRED` names it, has to run as the owner of that directory, and this owner
  has to be neither root nor the user of the kernel. The directory is made by root in a directory of root, so
  the service can change neither it nor its owner, and the mount names no user that could differ from the one
  of the unit. Anything else is a `503` and a warning with both numbers.
- Of the cookies only those the mount names pass, in both directions. The session of the panel never does, even
  when a mount names it.
- An answer is passed on as it comes, neither collected nor compressed. Of its headers only these pass, and they
  speak of that one answer: `Cache-Control`, `Content-Disposition`, `Content-Encoding`, `Content-Length`,
  `Content-Type`, `Cross-Origin-Resource-Policy`, `Referrer-Policy`, `Retry-After`, `Vary`,
  `X-Accel-Buffering`, `X-Content-Type-Options`, `X-DNS-Prefetch-Control` and `X-Frame-Options`, with
  `Set-Cookie`, `Location` and `Content-Security-Policy` under the rules of this section. Any other is dropped,
  one nobody has heard of too: `Clear-Site-Data` or `Strict-Transport-Security` would speak for the whole site,
  and `X-Accel-Redirect` would make an nginx in front open another path. A client that needs one more header
  needs a change here.
- Every request has a connection of its own, which ends when the browser leaves. The body of a request is read
  whole first. Up to 64 KiB it has 10 seconds for that. A larger one has 30, and it needs a single
  `Content-Length` of no more than the `body_limit` of the mount, 512 KiB for `/webmail`: beyond that it is a
  `413` before a byte of it is read. A body without that header may have 64 KiB and is a `413` after them.
- A body over 64 KiB also needs one of 32 places for such bodies, of which one address gets 8; without one it is a
  `503`, and smaller requests go on. The place is taken until the answer begins and for as long as the kernel
  holds the bytes, which a service that answers without reading them could draw out. The
  server itself, `127.0.0.1` and `::1`, has 8 places of its own beside the 32. So 40 large bodies take 20 MiB at
  the most: a body is copied into one piece of memory of its declared length as it comes, and one that comes by
  the byte holds none of the buffers it came in.
- The service has 2 seconds to take the connection, 35 to begin its answer and
  60 between two parts of it.
- At most 480 requests are on their way at once. An address gets no more than an eighth of the places that are
  still free, so one address alone comes to 53 and, the fuller the server, to fewer; an IPv6 address counts as
  its network of 64 bits. The bound of 128 for one address is thus reached by the loopback addresses alone,
  which take none of the 480 places.
- A socket that is missing, refuses, breaks or is late, and a request without a place, give `503` with
  `Retry-After: 5`. A stop of `keel serve` ends the answers that are still on their way at once.
- That `503` has no body, as every other refusal, with one exception: a browser that opens the path or anything
  below it, which is a `GET` or a `HEAD` with `text/html` in `Accept`, while the socket or its directory is missing
  or nobody listens on it, gets a page of `off_pages`. It is the one in the first language of `Accept-Language`,
  else the first of the list. The kernel takes the page as it is and knows nothing of what it says; the page
  comes with the policy of a refusal (`default-src 'none'`, `sandbox`), so it has neither styles nor scripts.
- The log names the mount and what went wrong, never a cookie, a query or a body. A service that does not run
  is a line at debug level, since its own journal tells more and every request would repeat it.

The service shares the origin of the panel, so a page of it could call the panel with the session of the
administrator who has it open. A service that was broken into may send any page, script and header under its
path. The kernel therefore sets the bounds, and the service cannot take them away. With `<own>` for
`https://<host><path>/`, where `<host>` is the one the service was told:

- Every answer of the service, whatever its status and type, gets a second `Content-Security-Policy`:
  `default-src <own>; script-src <own>; style-src <own> 'unsafe-inline'; img-src <own> data: blob:;
  connect-src <own>; frame-src <own>; worker-src 'none'; object-src 'none'; form-action <own>;
  base-uri 'none'; frame-ancestors 'self'`. That of the service stays, and both hold. One that names
  `report-uri` or `report-to` is dropped: a browser posts its report with the session to any path, and no
  policy forbids it. The kernel takes no such post for a call either ([10-contracts.md](10-contracts.md)).
- `Cross-Origin-Opener-Policy: same-origin` and `Permissions-Policy: publickey-credentials-get=(),
  publickey-credentials-create=()` take the place of what the service sent. The first cuts the tie between a
  window of the service and one of the panel, whoever opens the other.
- A redirect passes only with a single `Location` that is the path of the mount with a `/` at its end, letter
  for letter, since a browser does not compare the path with a policy any more once it was redirected. `304` is
  not one. Any other is a `503`.
- An answer whose `Content-Type` names `multipart` is a `503`: a browser takes each part for a document with
  headers of its own, and these bounds would not hold for it.
- A request with the header `Service-Worker` is a `403` and does not reach the service: a worker would answer
  for pages without these headers.
- A refusal of the kernel itself carries `default-src 'none'; form-action 'none'; base-uri 'none';
  frame-ancestors 'none'; sandbox`.

`hack/webmail-e2e.sh` puts a hostile service on the socket and proves this in Chromium, Firefox and WebKit.
Headers do not bound everything. What is left, and no header closes:

- A page of the service can look like the sign-in of the panel and show any address of it, and a password
  manager may fill it in. Of passkeys only Chromium knows the policy, and not in an empty window the page opens;
  the person still has to confirm.
- `localStorage`, `sessionStorage` of the same tab and the state of its history are shared. The panel keeps its
  looks, its open tabs, the tasks it follows and a sign-in through an outside service that is under way there.
  It reads them as foreign input: none of it gives a right, and the service at the other end ties such a sign-in to
  the person and the session.
- No browser lets a page write over the session cookie, but in Chromium and Firefox hundreds of other cookies
  push it out, and the person is signed out, as after a link to `/logout`. A browser that knows the
  `__Host-Http-` prefix ([10-contracts.md](10-contracts.md)) lets no page put a cookie of its own in that
  place; an older one does. The page can only put one it knows, so there the person may end up in the account
  of somebody else, as after a link to `/login?key=…`. It reads and uses none of the panel's own.
- A reverse proxy that decodes `%2f` before it passes a path on makes `/webmail/..%2fapi` a path of the panel
  ("Running KeelPanel" in `deploy/README.md`).

Sign-in through an outside service and passkeys need the setting `auth.shell_url`: an `https`
address, the only source of the return address a provider is given and of the relying party of a
passkey, never `Host` or `Origin`; for a passkey its host is a name, not an IP address
([05-modules.md](05-modules.md)). While it is empty or `http` no such method works. The service
itself calls the providers over `https`, so a host behind an egress filter lets it reach them, and a
provider inside the network needs a certificate the trust store of the operating system accepts.

## Configuration

`config.yaml` holds only what the process cannot start without; the file may be absent. Its keys
are `listen`, `socket`, `data_dir`, `database`, `tls`, `trusted_proxies` and `log`. A module
receives its own section through a `ConfigSection` contribution. Everything that is edited from the
UI lives in the `settings` module, not in the file.

```yaml
listen: 0.0.0.0:8443
socket: /run/keel/core.sock
data_dir: /var/lib/keel
database: postgres:///keel?host=/run/postgresql
tls: { cert: "", key: "", acme: "" }
trusted_proxies: []
log: { level: info, format: json }
```

Every key is optional. `database` may instead be a TCP URL such as
`postgres://keel:${KEEL_DB_PASS}@db.example.net/keel`; an empty `tls` means the self-signed
certificate under `<data_dir>/tls`. The values above for `log` are also its defaults. The defaults
of `socket`, `data_dir` and `database` are fixed by the kernel, not by a product bundle. The
enabled products are not a configuration key: they live in the database. Sections of modules
(`host`, `update`, `task`, `plugin`) are added by their `ConfigSection` contributions; their keys are
not fixed by this revision ([06-host.md](06-host.md)), except `max_running` of `task` (32, the jobs
that run at once, 4 to 1024, [05-modules.md](05-modules.md)) and those of `plugin`: `timeout_ms` (10000,
the answer time of every frame), `failures` (5, the failures that open the breaker), `quiet_ms`
(60000, the quiet period before the trial and the uptime after which a daemon's count of failures
starts again), `liveness_ms` (30000) and `backoff_ms` (1000, the first pause before a restart,
doubling up to `quiet_ms`). The kernel keeps every top-level key it does not know as
a raw section for those contributions and matches them at freeze: a section is validated
against the schema of the type the contribution names and a violation fails the start naming the
file, the section and the path, an absent section becomes the type's default, a section claimed
by two modules is a freeze error, and a top-level key no loaded module claims is logged as a
warning, so that the section of a disabled product stays valid. A misspelt key inside `tls` or
`log`, an unusable `listen` or `database` value, or a file that is not YAML fails the start with
a message naming the file and the key. An empty file is the same as no file. The default listen
port of the installation is open ([11-decisions.md](11-decisions.md)); the value above is only an
example, and M0 keeps the provisional default `127.0.0.1:1500` while the port is undecided. The
body limit of a request is a kernel constant, 1 MiB, and 32 KiB for a call without a credential, not
a key of this file; the multipart body of an `upload` is bounded by its file fields instead
([10-contracts.md](10-contracts.md)). Two more constants bound what an HTTP/2 connection takes in
before anybody reads it: 1 MiB for a stream and 4 MiB for the connection, so a request that is read
slowly holds up no other that a proxy sends through the same connection until four of them wait. A
connection carries at most 100 streams at once.

The HTTPS listener bounds the connections themselves, before the TLS handshake and by constants too.
It holds 512, and an address may open another while it has fewer than `min(64, max(1, free / 8))`,
`free` being the places nobody holds: an address alone reaches 57, its share shrinks as the places
fill, and a newcomer enters while one is left. An IPv4 address counts as itself, also when it comes
mapped into IPv6, and an IPv6 address as its `/64`. The loopback addresses count together, have 64
places of their own and take none of the 512, so `ssh -L 1500:127.0.0.1:1500 root@host` stays a way
in while the rest is taken, provided the installation listens on the loopback address or on every
address, as it does when `install.sh` is given no `--listen`. A connection over the limit is
closed at once, with no answer and a line in the log at debug level; none waits for a place and
none is put out for another. One that turned into a WebSocket keeps its place until it ends. A connection from `trusted_proxies` is not counted, since a
proxy brings everybody through a few addresses. A reverse proxy therefore has to be listed there, or
all its visitors share the places of one address, and what its clients may open is for the proxy to
bound.

The bodies of guests, the callers without a credential, have places of their own, held while a body is
being read and counted in the same way by the address of the client, which behind a trusted proxy is
the one the proxy names: 1024 for calls, at most 16 of them for an address, and 16 for endpoints, at
most 4 of them for an address ([10-contracts.md](10-contracts.md)).

The port looks at the first byte of a connection that has a place, without taking it. The one a TLS
handshake begins with goes to the handshake. A capital letter begins a request in plain HTTP: its
head is read up to 8 KiB, the answer is sent and the connection is closed, and neither a route nor a
module sees it. `GET` and `HEAD` with one valid `Host` and a target that starts with `/` get
`307 Temporary Redirect` to `https://`, the same `Host` and the same target, with
`Cache-Control: no-store`. The redirect is temporary because a browser remembers a permanent one,
and the port may serve something else one day. The address is the one the client sent and no other,
whether or not the client is a trusted proxy. A request that carries `Forwarded`, `Via`,
`X-Forwarded-For`, `X-Forwarded-Proto` or `X-Real-IP`, or that is made over HTTP/1.0, came through a
proxy, which would hand its visitors a redirect to the address they are at, without end: it gets
`400` and a line of text that says a proxy has to connect with `https://`. The values of these
headers are not read. A proxy that speaks HTTP/1.1 and adds none of them cannot be told from a
browser and gets the redirect. A `Host` is a name, an IPv4 address or an IPv6 address in brackets,
with an optional port, and a target is printable ASCII. Any other request gets `400` and a line of
text that says the port speaks HTTPS. The log has one line at debug level with the address of the
client and nothing of the request, since a target may carry a setup key. Any other first byte closes
the connection without an answer.

A connection is closed after 10 seconds without a finished TLS handshake, counted from the moment it
is accepted. The same 10 seconds bound a silent connection and all of a plain request: its head, the
answer and the wait for the client to close its side, until which the place is held; after 1 MiB
more from the client the connection is closed without that wait. One over HTTP/1.1 is closed after
150 seconds without the whole head of a request, counted from the handshake or from the end of the
answer before, which is also how long an idle one is kept: a proxy that keeps connections to the
panel open over HTTP/1.1 has to let go of an idle one sooner than that, or it may send a request
into one that is being closed. Over HTTP/2 a ping goes out every 60 seconds and the connection is
closed when it is not answered within 120, so one that is idle and answers stays open. A long
answer, an event stream and a WebSocket are not cut by these limits.

The runtime binds the listener before the kernel boots and attaches the dispatcher after it, so
`/healthz` answers `{ "status": "ok" }` from the first moment, `/readyz` reports `migrating` (and
later `draining`, or `database` when `SELECT 1` fails) with `503` until it reports `ready`, and
`/api/v1/*` answers `503 unavailable` in between ([10-contracts.md](10-contracts.md)); the readiness flags
belong to the runtime, not to a module.

## Updates

Releases are published on a channel described by a signed `manifest.json` with `version`,
`sha256`, `min_upgrade_from`, `contract` and `notes`; the head of a channel adds `expires_at`.

### The release channel

The channel lives at `https://dl.globalart.hu/keel/`, a host name compiled into the binary as the
default `update.channel_url`. Behind that name stands a raw repository `keel-releases` of the
Astrum Repository at `astrum.globalart.hu`, reachable through a route of the cluster; the name is the contract
with every installation, the storage behind it is not, so the repository can move to an object
store later without touching a single host. The layout:

```
https://dl.globalart.hu/keel/
  stable/manifest.json
  beta/manifest.json
  versions/<ver>/keel-<ver>-x86_64-linux-musl.tar.zst
  versions/<ver>/keel-<ver>-x86_64-linux-musl.tar.zst.sha256
  versions/<ver>/manifest.json
```

`stable/manifest.json` and `beta/manifest.json` are the heads of the two channels; the copy under
`versions/<ver>/` is the manifest the version was released with, kept so that a rollback and an
audit can read what was promised at the time; it never expires. Reading is anonymous for this
repository only: the manifest is signed and the archive is verified against the hash in it, and
what an installation may run does not depend on who can download the archive.

The channel is read over `https://` and over nothing else. `install.sh --channel-url`, the key
`update.channel_url` of `config.yaml` and `keel privileged update --channel-url` refuse an
`http://` address with a message that says so; a rehearsal channel on a network the operator
trusts is named explicitly instead: `install.sh --insecure-rehearsal-channel`, which, when the
address is `http://`, also writes `update: { channel_url, insecure_rehearsal_channel: true }` into
the `config.yaml` of the installation (and nothing about the rehearsal for an `https://` address),
the boolean `update.insecure_rehearsal_channel` of the `update` section (default `false`), and
`keel privileged update --insecure-rehearsal-channel`. The kernel keeps running with an address
the module refuses: `update.check`, `update.apply` and `update.rollback` answer
`update.error.channel_insecure` (or `update.error.channel_url` for an address that is no http(s)
base) and the rest of the kernel is untouched. Outside a rehearsal the clients of the root side and
of the kernel follow a redirect only when it stays on https and on the same host, and the
installer's `curl` takes only https redirects. The signature protects what is installed over plain
http as well; only the freshness of the head is left to `expires_at` below. A `file://` URL and an
absolute directory carry no network and need no flag.

A head carries one field the manifest of a version does not: `expires_at`, whole seconds since
the Unix epoch in UTC, inside the signed document, so that it cannot be changed without the key.
A man in the middle cannot forge a head, but without it he could serve an old signed one to a
fresh installation, or withhold a newer one, for as long as he liked. Every reader of a head
refuses one that carries no `expires_at` or whose `expires_at` is not after the current time:
`keel-release verify --head`, the root side of an update, the kernel's read of the channel for the
screen "Updates" (the errors `update.error.head_expired` and `update.error.head_no_expiry`) and
`install.sh`, which also refuses when the clock of the host gives no usable time. The refusal
also stands for a manifest of a version served in the place of the head, which has no expiry. A
refused head changes nothing: an installation that meets one keeps running the version it runs,
`update.check` answers the error, and the daily job raises no `update.available`; a fresh
installation stops before it unpacks anything, and `install.sh` says to try later, when the
channel has been refreshed, or to use another channel.

What this does and does not do: a head that has expired is refused, and that is all. Within its
window an old signed head is still accepted, so the expiry bounds how long a replayed or withheld
head can mislead, it does not make a stale copy of the channel impossible to present. The
installation keeps no record of the heads it has seen. The root side takes the version to install
from the request and checks it against its own signed manifest; it does not bind that version to
the one the verified head names, and uses the head for its freshness and its `min_upgrade_from`
alone. An update never moves to a version older than the one the installation runs; a request
moves down only to `bin/previous`.

A move down to `bin/previous` does not need a fresh head. The root side verifies the signature of
the head it reads for such a request but does not require its expiry, and the kernel reads the
head for its `min_upgrade_from` without requiring it, so `update.rollback` is not blocked by a
channel nobody has refreshed. It still reads the head and the manifests of both versions from the
channel, and the root side downloads the previous version again, so the channel must answer;
`keel privileged update rollback` works from the installation alone and needs neither.

`hack/release.py` sets `expires_at` on every head it writes, now plus 30 days by default
(`--expires-days`, between 1 and 365), and none on the manifest of the version. A head nobody
publishes again would expire, so the workflow `refresh-channel.yml` runs every Monday at 04:17 UTC
and on demand, and calls `hack/release.py --refresh stable` and `--refresh beta`: the script
reads the current head from the raw repository it writes to, with the deploy account, verifies its
signature with the release keys and rejects it if the signature is not valid, writes the same
manifest with a new `expires_at` (now plus the window), signs it with the key of
`KEEL_RELEASE_KEY` through `keel-release refresh` and uploads it like a release does. Nothing but
`expires_at` changes: a head whose payload `keel-release` would not reproduce byte for byte is
refused rather than rewritten, and the script reads the head again before it uploads and stops if
it changed meanwhile. A `beta` channel without a head, before its first pre-release, is reported
and left alone with exit status 0; a `stable` channel without a head, like any other failure,
fails the step, and the `beta` step runs even when the `stable` step failed. The workflow first lists the tags
`keel-v*` with `git ls-remote --tags origin` and refreshes only the channels a tag says were published
(a tag with a pre-release suffix is `beta`, one without is `stable`, the rule of `hack/release.py`):
before the first release the run prints why each channel is skipped, builds nothing and ends green,
and once a channel is published its missing head is a failure. The workflow builds
`keel-release` in a step that holds no secret and hands the secrets only to the steps that run
`hack/release.py` with that binary, so no build script of a dependency sees them. The workflow
and `release.yml` share the concurrency group `release-channel`, so that a release and a refresh
never run at once; GitHub keeps one waiting run per group, so a run that waits while another
waits is replaced and is started again from the Actions tab. With the weekly run the head signed
last expires after four weekly runs have failed in a row. The 30 days and the weekly rhythm are
defaults, which the owner may change in `--expires-days` and in the `cron` line of the workflow.
GitHub disables the scheduled workflows of a public repository after 60 days without activity in
it; the heads then stop being refreshed, and each expires at most 30 days after its last refresh.
With the key moved to an offline machine the refresh is run there by hand within the window.

Rolling out the expiry: heads published before the release that introduces `expires_at` carry
none, and the new clients refuse them. After that release every head it did not touch, typically
`beta` when the release is a stable one, has to be refreshed once by hand with
`workflow_dispatch` of `refresh-channel.yml`; the head of the channel the release is published on
is rewritten by the release itself.

Publication is the release workflow of M4: a tag `keel-vX.Y.Z` builds the musl binary, signs the
manifest with `hack/release.py` and uploads through the REST API of Astrum under a deploy account
`keel-release` whose secret reaches CI through `ci-cd sync-secrets`. The first releases sign in
CI with the key held as a repository secret, which is enough while the only installations are
our own; before the product is sold the signature moves to an offline machine, which changes
where `hack/release.py` runs and nothing else. The workflow is `release.yml`, triggered by
annotated `keel-v*` tags alone: it repeats the musl build, checks that the binary prints the
version of the tag, builds `keel-release` in a step that holds neither the key nor the password,
and runs `hack/release.py` with that binary, which packages the binary with
`config-sample.yaml` beside it and `install.sh`, `uninstall.sh`, `agent.yaml` and the unit files
under `deploy/`, writes the `.sha256`, signs the manifest of the version and the head with their
`expires_at` through `keel-release sign`, verifies both against the compiled keys (the head with
`verify --head`) and uploads the archive, its digest, the version's manifest and the head in that
order, then `install.sh` to the channel root. A
request that a network error breaks off or that is answered 429, 502, 503 or 504 is made up to
four times, and before an upload is repeated the path is read: the same bytes there count as
uploaded, and other bytes at a path under `versions/` stop the publication unless `--replace` is
given. A
version with a pre-release suffix lands on `beta`, any other on `stable`; the release notes are
the tag's annotation; a version the channel already carries is refused without `--replace`, and a
head never moves backwards. `contract` and `min_upgrade_from` of the next release live in
`crates/release/channel.json`, edited beside the workspace version. The `Build` workflow keeps
uploading the musl binary of every push as a short-lived GitHub artifact, which `install.sh
--binary` takes for a build that is not on the channel.

An update runs in two halves separated by the privilege boundary:

1. The `update` module compares the running version, the one `/boot` answers, with the head of
   the channel the setting `update.channel` names (`stable` or `beta`) at the address of
   `update.channel_url` in `config.yaml`. The address is startup configuration, not a setting,
   so no administrator points an installation at another channel from the browser. Anti-rollback
   is enforced by the minimum version stated in the channel manifest. The kernel side reads the
   payload of the signed envelope without verifying it, and refuses a head that is expired or
   carries no `expires_at`: the root side is the one verifier. A daily cron job raises the problem
   `update.available`, and a head that is not newer than the running version clears it. Only an
   equal version is `upToDate`: a head older than the running version is `blockedBy: ahead`, which
   happens when an installation of a pre-release reads `stable`.
2. The kernel drains the task queue ([05-modules.md](05-modules.md)) and takes a logical dump of
   the database: `COPY … TO STDOUT` over its own connection into
   `backups/pre-update-<version>-<instant>/`, one file per base table of the schema, loaded or
   orphaned, so the unprivileged process does not need to invoke `pg_dump`. This dump is taken
   before every update. Once the manifest of a dump is written, the same unprivileged process
   flushes the dump to the disk and removes the others of its kind, `pre-update` and `pre-restart`
   each on its own, so that they do not grow with every update: the newest dump of the version just
   updated from stays, that is the one just written, and the newest one of each of the two highest
   of the other versions. When the flush fails nothing is removed. A dump without a manifest was
   cut short; it takes no place and goes when it is older than the one just written. Only a
   directory whose whole name is that of a dump is touched, never through a symbolic link, and a
   failed removal is a warning in the journal that stops neither the update nor the restart. The
   log of the task names what was removed; the path in the log of an old task, and in `update_run`,
   may name a dump that is gone. Draining stops the task worker from starting a queued job and tells
   running jobs at their next checkpoint that they are interrupted, which is not a cancellation: a
   resumable one leaves its work as it stands. A refused update lifts the drain at once. After a
   written request the kernel looks every two seconds for the outcome the root side leaves (step 4):
   a failure lifts the drain at once and is written into the row of `update_run` (`failed_at`,
   `error`), a success keeps it for the restart, five minutes from it at least, and without a
   readable outcome the drain is lifted after fifteen minutes should the service still run. When the
   drain is lifted, the resumable jobs that had stopped for it go on from their checkpoints without
   a restart.
3. The kernel writes `update.request` with the requested version, channel and the requesting
   principal; an unconsumed request is replaced. The whole of steps 1 to 3 is the task
   `update.apply`, run from the button of the screen "Updates" or by `keel update apply`. A call
   that the channel does not allow (`update.error.up_to_date`, `update.error.ahead` or, on `beta`,
   `update.error.ahead_beta`, `update.error.min_upgrade_from`, `update.error.contract`) or
   whose channel cannot be read is refused before the task is queued;
   the task checks again when it runs. A channel that has not answered in four seconds does not
   refuse the call: the task is queued and decides.
4. `keel-update.path` fires. The root code path first reads the head of the channel and
   refuses it when its signature fails or it is expired or carries no `expires_at`, then
   downloads `versions/<ver>`, verifies the
   Ed25519 signature and the sha256 from the manifest, switches the `bin/current` symlink,
   refreshes the unit files from the release and restarts the service. The root side knows one
   operation only — install signed version X — and takes no commands from the request beyond
   the version to install. The request file is opened once, without following a link and without
   blocking, refused unless it is a regular file, and read up to a limit. The previous version is
   the symlink `bin/previous` beside `bin/current`, written at every switch, and the signed
   manifest of every installed version is kept as `versions/<ver>/manifest.json`; a version
   without one has an unknown contract. `min_upgrade_from` is applied twice: the requested
   version must not be below the head's value, and the running version not below the target
   manifest's. A read of the channel over http that is cut, times out, finds no connection or
   answers 5xx or 429 is tried three times in all, two and then five seconds apart, a download
   starting from an empty file each time; any other answer, a file over its limit, a failed write
   and a failed verification end the update at the first attempt, and no attempt begins later than
   ten minutes after the start. A request for the version `bin/current` already points at finishes
   an installation that was cut after the switch: the root side verifies the signature of the
   installed manifest, refreshes the unit files and restarts the services without reading the
   channel.

   After every restart of the kernel, and after a return or a rollback to the former version,
   the root side runs `systemctl try-restart keel-webmail.service`, which restarts a mail client
   that runs and leaves alone one that does not. When that fails, it is a line in the journal and
   the update goes on.

   Once the services have restarted, the root side leaves three versions in `versions/`: the one
   `bin/current` points at, the one `bin/previous` points at, whatever its age, and the newest of
   the others. So a rollback to `bin/previous` always has its files; an older version is in the
   channel only. Only a directory whose name is exactly a version is removed, never a link, a
   file or another name. When either link is broken nothing is removed. A directory that cannot be
   removed is a warning in the journal and the update still counts as done. A failed restart and a
   rollback remove nothing.

   When `systemctl` cannot restart the services on the version just switched to, up or down, the
   root side returns to the version that ran before: `bin/current` points at it again, then
   `bin/previous` at what it named before the update, or is removed when there was none, the unit
   files of that version are put back and the services restart. It does so only within a contract,
   the rule of a rollback: both installed manifests must verify and carry the same `contract`, and
   the binary must still be there. Otherwise the new version stays current and the error says why.
   A request that finishes a cut installation returns to `bin/previous` under the same rule and
   then removes that link, since what it named before the switch is no longer known. The update has
   failed either way: the exit code is not zero and the outcome names the version that did not
   start, the error of `systemctl` and the version the server is back on, or both errors when the
   return fails too; the links then stay on the former version. A rollback by the operator, with or
   without `--restore`, never returns by itself.

   How the run ended is left in `/run/keel-update/result.json` as `{"version","requested_by",
   "finished_at","ok","error"}`, before the services are restarted when it succeeded, and before
   they are restarted on the former version when the new one did not start, so that the kernel that
   comes back finds the failure and shows it on the screen "Updates". Root creates
   the directory (0755) and replaces the file (0644) atomically, and does not write into a
   directory that is a link, belongs to another account or is open to others; it never writes the
   outcome under `/var/lib/keel` or `/run/keel`, which belong to `keel`. `error` is one line of at
   most five hundred characters, `version` is `null` when the request could not be read, a run that
   finds no request leaves no outcome, and an outcome that cannot be written is a warning in the
   journal that changes nothing else. The kernel reads at most 4 KB of a regular file, never through
   a link, and takes an outcome for its own only when `update.request` is gone and the outcome is
   not older than the request and names the same version or none. A kernel that was
   restarted while it waited reads the outcome when the module starts, and one that starts as the
   version the last run asked for clears a failure recorded for it, so the rollback is offered
   again. The screen "Updates" reads the channel first, so a failure that happened while the channel
   was unreachable shows once the channel answers again. The path is `update.result_path` of
   `config.yaml` on the side of the kernel and `--result` on the side of root. Either side works
   with an older other one: without an outcome the fifteen minutes stand.
5. The new binary starts, runs its migrations before opening the port, marks tasks that were
   running as `interrupted` and restarts only those declared resumable.

The service stops in the same order for an update, a restart and a shutdown, the one given above:
`/readyz` answers `draining`, and the byte streams end before the modules stop, the audit among
them, so the end of every stream is in the trail. What a stream was connected to runs on.

There is one release train: the channel manifest carries one `version`, and an update moves every
enabled product at once; rollback moves all of them back; the pre-update dump covers every loaded
module's tables.

Postgres is not touched by an update. Migrations within a major are additive (add table, column
or index; no rename or drop), so `update rollback` within a major switches the symlink back
without down migrations. Crossing a contract boundary backwards is possible only with
`--restore`, that is by restoring the pre-update backup. `update.rollback` and `keel update
rollback` write an install request for the version the installation was updated from, read from
the module's own history without the runs that failed, and the root side installs a lower version
only when it is the one `bin/previous` points at and lies within its contract; anything else is
`keel privileged update rollback`, run by the operator. With `--restore` the root side stops
`keel.service` instead of restarting it and prints the `keel restore` the operator runs, since the
pre-update dump is a directory and `keel restore` reads a `keel backup` archive.

The signing key is kept offline; `previous_keys` compiled into the binary allow key rotation.
Compromise of the signing key would compromise every installation, which is why the root side is
limited to a single operation and does not read commands from the request. The M4 acceptance test
is an update from 0.1 to 0.2 by a button in the UI and a rollback without losing the database.

## Backup and restore

A backup is a `tar.zst` archive with a manifest recording the keel version, the enabled products
and the schema versions of the modules. It contains:

- the database: a logical `COPY` dump of every base table of the schema, taken in one `REPEATABLE
  READ` snapshot over the kernel's own connection with the column list in each statement and the
  generated columns left out; `pg_dump` is not consulted, since the archive has one reader;
- the regular files of `/etc/keel/` without those for root alone (below), `instance.id` and the TLS
  material of the data directory;
  brand assets live in a table of the `settings` module and travel with the dump, and plugins
  join with M7;
- contributions of every loaded module through `BackupSource` (for example the zone files
  contributed by `dns-zones` as `dns.zonefiles`), one directory of the archive each, named with
  the module's prefix; a source without a restore hook is archived and skipped by the restore.

A backup can be made without the data of customers. A source that carries such data says so with
`BackupSource::customer_data()`: these are `hosting_database.dumps`, the MariaDB databases of this
server, and `hosting_mail.maildirs`, the letters. They do not run then, and the manifest names them in
`omitted`; an archive of an earlier version has no such field and left nothing out. The other sources
learn it from `BackupDir::customer_data()`. `keel backup` and `backup.create` always take everything.

The backup runs as `keel` and goes on without the files of `/etc/keel` that are for root alone. The
manifest names each in `leftOut` with the field `file`, and with `without`, what a restore without it
means, when a module has said so; an archive of an earlier version has no such list. The same is said as a
warning by `keel backup`, `keel backup inspect` and `keel restore`, in the log of the task of
`backup.create` and of a scheduled copy, and in the journal of the service. Left out is

- a file a source names with `BackupSource::root_file(file, without)`, whoever runs the backup and whatever
  its mode is. `hosting-mail` names `mail-keys.key`: the database holds the keys of the mail domains sealed
  with it, so an archive never has both. After a restore on a server that has another `mail-keys.key` or
  none, the domain keys are made anew and their DNS records change, unless root copies the file over from
  the old server before the panel starts there with the restored database: from then on a key that does not
  open is retired, and the panel does not go back to it although its row keeps the sealed copy;
- a file or directory, such as `node.yaml`, that root owns and neither others nor a group but that of root
  may read, when the backup is denied it, and also when root runs the backup and could read it.

`config.yaml` is never left out: when it cannot be read, the backup fails, whoever owns it. So does
every other read that fails, also in the data directory.

`keel backup [--out <path>] [--with-secret-key]` writes the archive, by default
`<data_dir>/backups/keel-<version>-<instant>.tar.zst`, never over an existing one; `keel backup inspect
<archive>` prints its manifest; the screen "Backups" runs `backup.create` as a task whose archive is
offered for download. Both stay on this server; only the copies of the schedule below go to a storage.
An assistant that asks for `backup.create` is held to limits of its own
([02-functions.md](02-functions.md), "Functions open to assistants").
Backups are readable by `keel` alone: the panel makes `<data_dir>/backups/` and the directories
`.staging-*`, `.restore-*` and `pre-restart-*` with the mode 0700 and the files with 0600, also those it
writes on the way. The dump before an update from the screen, `pre-update-*`, has the usual modes, and so
has `<data_dir>/backups/` when that dump is the first to need it; it is `<data_dir>` itself, 0700 in the
unit, that closes them to others. Other directories missing on the way to `--out` are made with the usual
mode. The per-site backups of `panel` are archives of their own in the agent's root `backups`, taken and
restored by `hosting-backup` as tasks of that module ([06-host.md](06-host.md)), and copies of them can
go to an S3 storage ([04-storage.md](04-storage.md#sending-of-the-copies)); the installation backup
carries the module's four tables like every other table and none of the site archives or copies of
databases, and its sources `hosting_database.dumps` and `hosting_mail.maildirs` read their
configuration from `BackupDir` and reach the host agent through the attach hook, so `keel backup`
carries them without starting any module.

**A copy on a new server.** `keel backup fetch` brings a copy of the panel from its storage to a server
where only the binary is installed. It opens neither the database nor the control socket, takes no lock,
and reads the configuration only for `data_dir`. It asks for the address, the bucket and the folder on the
terminal when they are not given, and without a terminal the error names the argument. The access key, the
secret key and the password come from `KEEL_STORAGE_ACCESS_KEY`, `KEEL_STORAGE_SECRET_KEY` and
`KEEL_STORAGE_PASSWORD` or a hidden answer, and are never arguments. A wrong password can be typed three
times. How the copies are found and checked is in
[04-storage.md](04-storage.md#finding-copies-without-the-database).

Without `--id` it takes the newest copy by the time in its description, and says so when an earlier copy
holds an archive that was taken later. Copies of several installations are refused with their names until
`--server` chooses one. Copies of one server under different keys, or some that are left out because of their
key, password or signature, are listed and refused until `--id` chooses one
([04-storage.md](04-storage.md#finding-copies-without-the-database)). The rule of `keel restore` about
versions is applied before the download. The archive goes to `<data_dir>/backups/` or `--out`, and the passphrase of `secret.key` to a file of the mode
0600 beside it or to `--passphrase-file`; neither replaces a file, and the passphrase is not printed. SIGINT,
SIGTERM and SIGHUP stop the download and remove what was written of it. At
the end the command prints what to run: stop the service, restore, remove the file with the passphrase and
start the service. `keel restore --passphrase-file <path>` takes that file, before
`KEEL_BACKUP_PASSPHRASE`, and warns when others can read it. The files belong to the user who runs the
command, so it is run as `keel`; started as root it warns and adds the change of the owner to the
commands.

**The schedule of the panel.** `backup.schedule.get`, `backup.schedule.edit` and `backup.schedule.run`
are for the level `admin`, and `backup.schedule.storages` offers the storages with a password. The
schedule is off until somebody turns it on. No copy on this server is allowed only with a storage, and
a storage needs a number of copies of at least one. `backup.schedule.get` also gives `storageName`, and
the time both as five fields and as `every`, `at`, `weekday` and `day`; `backup.schedule.edit` takes
either and is the screen behind the button of the list. The
job `backup.schedule.hourly`, on the hour, looks whether the time has come, so the schedule is exact to
an hour. A time that was missed while the panel stood still gives one copy, no matter how many were
missed. The copy is made by `backup.schedule.take`, an internal task of the mode `read` in the class
`backup`: a transaction that lasts as long as a dump would hold up the rest. Before it, `.staging-*` in
the directory of the backups is removed when it is older than a day, because such a leftover holds the
settings and a dump; a younger one may belong to a `keel backup` that is running. `pre-update-*` and
`pre-restart-*` are never touched. The same hourly job offers an archive again that the storage
refused, and removes from this server what has arrived beyond the number. How the archives are kept is
in [04-storage.md](04-storage.md#scheduled-copies-of-the-panel).

The source `backup.schedule.state` raises `backup.schedule.problem.failed` when the last copy did not
end well or the panel was stopped in the middle of it, and `backup.schedule.problem.unsent` when the
newest copy has not arrived and there is a reason. Both are over by themselves with the next good copy or
when the copy arrives, and neither is raised while the schedule is off. A copy a person stops is no
problem, and a restore from a scheduled copy raises none. The reason is told in words
without paths; the whole error is in the log of the panel.

`backup.list` shows the archives of the directory and the scheduled copies that are only in a storage.
`here` says whether the archive is on this server; `places` names where a copy lies in words that are
ready to be shown, "Server" in the language of the person and then the names of the storages, and is a
column of the screen; `sending` is `waiting`, `sending`, `failed` or `null`; `state` is `ready`,
`sending` or `unsent`, and `reason` says why a copy did not arrive and names the files left out of an
archive of this server, all of them in the title of the cell; `scheduled` and `customerData` say
who made it and what is in it; `taken` is the time in the time zone of the reader, which the questions
before a restore and a deletion show. The notice above the list says what the schedule does, warns when
it is off and warns with the reason when its last copy failed. A row can be
downloaded, restored and deleted, and a copy that is only in a storage too: `backup.download` streams it
from there without a file on this server, and a restore fetches it first. `backup.delete` removes the
archive from this server and from the storages. It refuses the whole choice when one of the archives
waits to be restored at the next start, is named by a restore that waits in the queue of the tasks or
runs, or is being read from a storage at the moment. The question before it says how many copies go
from this server and how many from the storages, and warns when no whole copy of the panel is left.

Copies in the storages are looked after without anybody's help. At the start the panel takes up again
what the last process was sending, whether it was stopped or broke off, and cancels the uploads it left.
The job `backup.copy.hourly`, at minute 23, tries again what failed or found no room, and removes what
expired. It also checks the storages that are down or full when they have nothing to send. The job
`backup.copy.daily`, at 03:47, does the same and cancels unfinished uploads nobody has a record of. A
storage that is down or full stands among the problems of the panel until it works again. After the key
was corrected or the limit was raised, the copies that waited go at once; a check from the list of
storages does the same.

The job `hosting.backup.scheduled`, at the start of every hour, first starts the backups that came due,
for the rule of all sites and for the exceptions with a time of their own. It then runs
`hosting.backup.tend`: backups that did not get into the queue of their storage are offered again, a
backup whose storage was disconnected stops waiting for it, and what arrived in the storage and is extra
is removed. The same holds for the copies of databases on other PostgreSQL servers. Copies of a database
that neither the panel nor its server has any more get their term of 30 days in the storage here, and
the unfinished dumps that a broken task left are removed; a finished one never is. Any other archive is
removed only after a new backup of its site. A site whose backup could not be started is named in the
log, and the others are started all the same. An earlier version started after a rollback knows neither
the rule nor the storage: it backs up the sites with a schedule of their own, keeps `keep` archives of
each and 7 of the others, and counts a backup that is only in the storage among them; the copies in the
storage stay. A copy whose backup the earlier version deleted has no row in the list any more and is
removed by hand in the bucket.

While `mariadb` is `inactive` or still stopping (`deactivating`), and it does not start with the
server or its component is turned off, `hosting_database.dumps` leaves the databases of this server
out, logs a warning and writes `databases.json`,
`{"reason":"turned_off","databases":[{"id","name"}]}`, into the directory of the source
`hosting_database.undumped`, which is empty otherwise. In a backup without the data of customers this
source lists all databases of this server itself, with the reason `omitted`. The state of the service is asked of the
agent, because `keel backup` does not load the state of the components. A MariaDB in the state
`failed`, or one that does not answer for another reason, fails the backup even while its component
is off. When MariaDB is turned off in the middle, the dumps already made stay in the archive and the
list names the rest. The list is a source of its own because dumps have no
restore hook, and `keel restore` goes on to say that they are left in the archive. A restore loads no
dump, whatever the archive holds, so every restore marks the databases of this server: the column
`undumped` is true by default and the restore forgets it, which reaches an older archive without this
source too, and the restore of the source marks the `active` rows again and logs why. Neither touches a
database. When the component is turned on, and in the hourly job, the marked names are compared with
the databases of the server: one that is there loses the mark, one that is not becomes `error` with
`hosting.database.error.no_dump`. Nothing is created or dropped; Retry creates an empty database, and
the content comes back with the backup of the site.

The database users of this server come back with their passwords. The panel keeps no password, so the
source `hosting_database.logins` asks MariaDB through the agent for the string it checks each one
against (`user.secrets`, [06-host.md](06-host.md#mariadb-names-and-the-journal)) and writes
`logins.json`, `{"logins":[{"id","name","method","secret"}]}`, with every string sealed by the data key of
the installation; the data of customers has no part in it. It covers the `active` and `suspended`
users the panel created on MariaDB of this server. A user whose string is still waiting for its "Retry" and who is
not on the server keeps that one. When MariaDB is off, does not answer or is not installed, the backup
is made without the strings, and one warning gives the number of users left out. So does `keel
backup`, which does not load the data key: it carries only the strings the panel has already sealed,
while a backup made by the running panel, by hand or by its schedule, carries them all. On another server
they open only with the data key, which the copies of the schedule in a storage carry and a backup made by
hand on the screen does not.

Every restore marks these users in the column `uncompared`, as it does with the databases, and puts
the strings into the rows with the same id and name. A damaged file is left out with a warning, and the
rows keep the strings the restored database has. The marked users are compared with `user.list` when
the databases are:

| On the server | The row |
|---------------|---------|
| the user is there | keeps its state; the string is erased, since the password on the server may be newer |
| the user is there, and the row says it was absent when the copy was made | stays `error`, now with `hosting.database.error.login_there` and `on_host = true`, so "Retry" needs no password and sends the rights; the string is erased |
| the user is not there, and the string opens with the data key | `error` with `hosting.database.error.login_absent_kept`; "Retry" with an empty password creates the user with the former one, a typed password goes first |
| the user is not there, and there is no string | `error` with `hosting.database.error.login_absent`; "Retry" asks for a new password |
| no answer | stays as it is and is compared again in the next hour |

The comparison creates nothing. "Retry" gives the user its rights on the databases again, and locks it
when the account is suspended. The string goes once the user is created or its password is changed,
and stays after a failure. A "Retry" that fails for a user of a restored row asks `user.list` whether the
user is there all the same, since an answer can be lost after the user was created: one that is there
gets the typed password, or keeps its own when none was typed, and the rights follow. Such a row is known
by its string, or by `hosting.database.error.login_absent`, which moves to its `detail` when a "Retry"
fails for another reason and which the list does not show there. A row that never had its user on the
server has neither and takes over none that is there. A restart of the panel leaves the rights of a user
that is not on the server, or stands with `login_there`, waiting for that "Retry".

A restored backup without the data of customers has the mailboxes with their passwords and no letters:
the letters come from the backups of the sites.

A restore brings back the tasks by the clock, which the host may still run elsewhere. The source
`hosting_schedule.confirmed` makes every restore forget the column `confirmed` of
`hosting_schedule_task`. After the start a task that stands at the agent with the same fingerprint is
confirmed by itself; the others are left out of the list of their user, and what the agent holds beside
the confirmed ones is removed, until the owner, its reseller or an administrator turns them on
(`hosting.schedule.confirm`). Nothing is confirmed while the agent does not answer.

A restore also brings back hosting users the host may not have. The source `hosting.confirmed` writes
nothing into the archive and restores nothing from it; it makes every restore, of an older archive
too, forget the column `confirmed` of `hosting_user`. After the start the panel compares the `active` and `suspended` rows
without that mark with one `host.user.list`, and asks `host.user.check` for each name that is not in
it, one after another. Until then the row is not in `error` and has no "Retry": the list of users
shows the problem `unconfirmed` and the form of the user says that the panel has not found it on the
server yet (`hosting.user.hint.notFound`).

| On the host | The row |
|-------------|---------|
| an account in the uid range with the home of the row | keeps its state and takes the `uid` of the host |
| no account | `error` with `hosting.user.error.missing`; "Retry" creates the account with an empty home |
| an account outside the uid range or with another home, or a group of that name outside the range | `error` with `hosting.user.error.taken`; nothing is applied to that account, and it stays when the row is deleted |
| no answer, or an error in place of the list | stays as it is and is compared again after 2 seconds and then more rarely, up to every 5 minutes |
| a list, but no clear answer about this name | stays as it is and is compared again after 2 seconds and then more rarely, up to once an hour |

Until a row is compared nothing is done in the home of its name: the file manager answers
`hosting.file.error.homeless`, and a new site, an FTP login and a backup or restore of a site answer
`hosting.site.error.user_pending`. The server block and the pool of its sites stay as they are, so a
change of a site, its suspension included, reaches the server only after the comparison, at the next
of the retries that start at 30 seconds; no error is written to the site. An FTP login changed in the
meantime goes into error and is written again when the user is there, at the retries that start at 2
seconds ([06-host.md](06-host.md)).

The log names the number of unclear rows and the first of them, once for as long as the same rows are
unclear. An account whose home was put back is taken again by "Retry", by the first row of
the table. The comparison creates and removes nothing on the host, and a row that changed meanwhile is read
again. A row deleted before it is compared, alone or with its account, takes the account on the host
with it only when the agent names one in the uid range with the home of the row; a suspension, a
resumption and a new shell reach the host before the comparison under the same condition. A user the
panel creates gets the mark at once, and the migration that adds the column marks every row, so an
update of the panel compares nobody. The sites, databases and mailboxes of a user in `error` stay in
the panel. A server block that could not be written meanwhile is tried again up to an
hour after the user is back; a restart of the panel does it at once.

A site backup is taken by `hosting.backup.create` and by the cron job
`hosting.backup.scheduled` as read-mode tasks: a write-mode task commits or rolls back with its
outcome, which would hide the pending row while the host packs, erase the error row of a failed run
and leave the archive of a rolled-back run without its row. A site backup is therefore not recorded
in `audit_call`, though the task row and the agent's journal record it. The dispatcher refuses a
read-only token only on a write, so `hosting.backup.create` refuses one itself
(`403 keel.error.token_read_only`) before a task is made. A restore is asked for in a write,
`hosting.backup.restore`, which is audited and takes an idempotency key; it checks the backup and its
site and enqueues `hosting.backup.apply`, an internal read-mode function, whose task the answer
names. So no transaction of the panel is open while the host works, for hours at worst, and the
outcome of a restore is in its task, not in `audit_call`.

What the panel holds may therefore change under a running task, and the task looks again before each
step. A backup writes its outcome only over its own row while that is still `pending`; when the row
was deleted, with the site, the account or by hand, the archive is removed and the task fails. When
the database refuses that write, the task makes it once more after a second. When the database stays
away for longer, the row is left `pending`: the hourly job of the schedules, which runs with the
part turned off as well, turns every `pending` row this process is not making a backup for into the
error a restart gives it, `hosting.backup.error.interrupted`. A
database deleted meanwhile is left out with a line in the log. A restore stops once the site is gone,
and after each PostgreSQL database it sends the rights that changed since it read them again, so
neither a right given nor one taken in between is lost to the exchange. A start turns every backup
still `pending` into an error, since its task ended with the process, and then removes from the root
`dumps` the files `keel-panel-<run>-<n>.sql` and `keel-panel-<run>-pg<n>.dump` whose run is older than
the start; the dumps of `keel backup` and of the mail have other names and stay. A dump the agent is
still writing when the panel comes back may appear after that and stays until the next start. The
half of a dump an agent left when it was killed carries a hidden name and is removed by the agent
itself when it starts ([06-host.md](06-host.md)). API tokens and sessions are
stored as SHA-256 hashes, so an archive contains no usable keys. `secret.key` is included only with
`--with-secret-key` and in a scheduled copy that goes to a storage, protected by a passphrase, and
`keel restore` puts it back only with `--with-secret-key`; values of type `Secret` in the dump are readable on
another host only with that key. The M4 acceptance test is a backup taken on one VM and restored on
another with two-factor authentication still working.

`restore` runs with the service stopped and consults a compatibility table by major version: the
same major alone, and never an archive newer than the binary, since an additive migration may
have added a column this binary does not know. The enabled set is restored with the database,
because it lives in `keel_kv`; `restore` refuses a binary that does not carry one of the bundles
the manifest names, and the next start reports what the restored set changed. It runs the
binary's migrations for the products the manifest names, then in one transaction truncates every
table of the schema except the migration ledgers and loads the dump parents first, realigning the
sequences; the ledgers stay the binary's, so the next start re-runs nothing. Before the commit the
same transaction returns to their defaults the columns the loaded modules' `BackupSource`
contributions forget, because they describe the machine the dump was taken on and not the one it
lands on. `dns-zones` forgets the digest under which a zone was last published and whether the
index of bind includes it, the digest of the last pull of a primary and what a replica had loaded,
so after a restore on another machine the next run of the minute job `dns.secondary.tick` writes
the index, the key files of the secondaries and the file of every primary that serves replicas,
and publishes every active zone that is not suspended again with a higher serial; until then the
pull of a secondary still lists every zone that was published before the restore, so it deletes none
of its copies. The file of a
primary that bind cannot open is written again from the database before the primary is taken out
of the index; one that bind refuses after that leaves the index as before. Without
`--with-secret-key` the wrapped data key of the dump is kept when this host's `secret.key` opens it
and dropped otherwise, so a restore on another host boots with a new data key while the sealed
values of the dump do not open: a sign-in method reads `broken` until its secret is entered again,
while linked identities and passkeys hold nothing sealed and work at the same address, and a repeat
of a call recorded before the restore gets `409 idempotency_mismatch` until its record expires
([04-storage.md](04-storage.md)). The instance
key, sealed under that data key, is dropped with it, so a copy restored on another host comes up
under the instance id of the dump with a new instance key and with the dump's links, whose sealed
tokens do not open: before it pairs again with a neighbour, an administrator on each side deletes
the stale link with `peer.delete` ([07-ecosystem.md](07-ecosystem.md)). A restore with the key keeps
the identity and the links. The configuration file the restore runs with is never overwritten: the
archive's copy lands beside it as `config.yaml.restored`, and when `/etc/keel` is not writable by
`keel` the archive's tree lands under `<data_dir>/backups/<archive>.etc/`, since `agent.yaml` is
root's policy and root copies it. Restore from the UI is `backup.restore`; its task
`backup.restore.apply` fetches the archive from the storage when it is not on this server, checks it
and writes `<data_dir>/restore.request`. `keel serve` consumes the request before it opens its port,
so the restore runs at the next restart.

A request is tried once. When the database answers, the start renames the request to
`<data_dir>/restore.unfinished` (mode 0600), writes the mark of the restore over it and restores; while
the database does not answer, the request waits. A rename needs no room on the disk, so when the mark
cannot be written, the restore does not begin and the request in its place tells that nothing changed.
A mark that says the database is already that of an archive is not replaced by a bare request: it stays,
and the request is removed. `keel restore` writes the same file before it begins. A restore that ends removes the file. One
that fails or is cut off ends the process and leaves the file, and the next start serves without a second
try. The file holds the path of the archive, the time, what stopped the restore (the step and the
SQLSTATE of the database, a path and the kind of its error, or the name of the source; never the
words of the error, which may quote what the archive holds and are in the journal alone) and the
number of the file of `keel_kv`. A replaced table has another number, so the panel knows after any
end of the process whether the database is the previous one or that of the archive. A database without
that table has no number: it counts as replaced only once the restore wrote so, after the replacement.
Every restore takes the number anew, and that the database is already that of an archive stays until
a restore ends.
The source `backup.restore.state` turns the file into a problem on the dashboard with a notification
to the administrators: `backup.restore.problem.unchanged`, a warning for a week that then goes without
a notification, when the previous database serves, and `backup.restore.problem.half`, critical until a
restore ends, when the database of the archive serves while files or sources did not all come back.

## Observability

- Logs go through `tracing` in JSON or text, selected by `log.format`. `log.level` is a filter of
  levels by target, such as `info,keel_kernel=debug`, and no value of it lets out what the library
  of WebSocket connections writes, since that is the content of consoles. Log levels can be changed
  per module at runtime. A ring buffer of 10 000 entries backs the `keel.logs.tail` function and
  the support bundle.
- Every response carries `X-Keel-Request-Id`; the host agent writes every operation to journald
  with the actor and the request id ([06-host.md](06-host.md)).
- Call counters and latency histograms are to be exposed in the text exposition format, with OTLP
  export as a cargo feature; neither is built yet, and the support bundle carries the `/readyz`
  answer in their place.
- `/healthz` reports liveness. `/readyz` reports readiness: the database is reachable, migrations
  are applied, and the process is not draining.
- The `notify` module keeps a problem registry with idempotent raise and clear for disk space,
  TLS, migrations, the outbox and cluster nodes; open problems are counted in `/boot`
  and shown on the dashboard ([05-modules.md](05-modules.md)).

## Diagnostics and support

`doctor` checks the installation end to end: directory permissions, units, TLS, the database
(version, socket, role rights), migrations, the host agent and free space; that every
enabled product is carried by the binary; and the orphaned modules and
the accounts left in `deleting`, if any. It prints one line per check with `ok`, `warn` or
`fail` and exits 1 when a check fails. The checks are the functions `keel.doctor.run` and
`keel.logs.tail` of the kernel's own module `keel`, behind the screen "Health" of the system
group, since the registrar admits a function only under its module's prefix; every
operating-system parameter of a check is a flag of the CLI (`--opt`, `--unit-dir`,
`--systemctl`, `--agent-socket`) with the defaults of this document, and the function never
lets a caller name a binary.

On a node of a cluster, a host with `node.yaml` beside `config.yaml`, there is no database to ask, and
`doctor` runs the checks of a running server instead, with the same output and exit codes
([13-cluster.md](13-cluster.md), "Checks of a server"). There it is run as root, since the files of a
node are closed to others.

`support-bundle` collects the configuration with secrets redacted, logs, the migration ledger, the
tail of the audit log, open problems and metrics, into
`<data_dir>/support/keel-support-<version>-<instant>.tar.zst` or `--out`, written through a
temporary created exclusively and renamed. The audit tail and the problems are read from the
tables, so the bundle works with the service stopped; the password-like keys of a section no
loaded module claims are redacted too, so a disabled product's section cannot leak. Every session, API token, one-time login key and
peer token found in the text of any member is replaced by `<prefix>_<redacted>`. Redaction uses the same `secret` flag of the
field schema that masks values in logs and audit ([02-functions.md](02-functions.md)), and CI runs
a test that the bundle contains no secrets; the M5 acceptance criteria repeat that check.

## Open questions

These items from [11-decisions.md](11-decisions.md) affect this document directly and are not
decided:

- Whether Postgres is installed from the distribution's packages (one dependency, upgraded with
  the operating system) or shipped privately under `/opt/keel/pg` (one version everywhere, but
  its own upgrade path and responsibility for the data).
- The default listen port of the installation.
