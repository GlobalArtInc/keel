# The root boundary: keel-host

This document describes how a Keel installation touches the operating system: the rule that the
kernel process is never root, the single privileged code path of an installation and its two
policies, the `keel-host` and `keel-host-agent` crates, the typed operation catalogue, the
`agent.yaml` policy, auditing of operations, impersonation, configuration templates, the agent
protocol, and how the same model extends to a cluster of nodes. The dispatcher that calls into
this layer is described in [02-functions.md](02-functions.md); delivery, directories and systemd
units in [09-operations.md](09-operations.md); the decision record in
[11-decisions.md](11-decisions.md).

## Principle

The kernel process is never root. Every installation has exactly one privileged code path: the
`privileged` subcommand of the same binary, run under one root unit, with a set of policies that
decides what that subcommand is allowed to do:

- the `update` policy is always present — it installs a signed release;
- the `host` policy — the operation catalogue described below — is used only while the `host`
  module is loaded, which is the case when an enabled bundle names it.

On an installation where no enabled product manages the operating system (billing alone) the
kernel never connects to the agent, and the privileged unit serves the `update` policy alone.
That the kernel is clean is proved elsewhere: nothing in `keel-kernel` or `keel-system` needs the
agent to exist, and CI holds this on the cargo dependency graph — `keel-kernel` depends neither on
`keel-system` nor on `keel-host`, `keel-system` depends only on `keel-sdk`, on `keel-words` for
its dictionaries and on the libraries `keel-storage` and `keel-age` for the module `backup` and
`keel-link` for `cluster`, and a composition without `keel-host` is built
in the matrix. The `update` system module reaches the root unit through a request file, not through
`keel-host` (see [01-overview.md](01-overview.md), layer table).

The library knows nothing about nginx or bind as such: configuration templates are brought by
product modules. `keel-host` and `keel-host-agent` are L4 libraries that the `keel` binary links.

The security statement that follows from the split: a compromise of the kernel process gives the
attacker the operation catalogue, constrained by policy, not a shell.

## Processes and who talks to whom

On a host there are five kinds of process, plus local clients.

| Process | Identity | Listens on | Connects to |
|---------|----------|------------|-------------|
| `keel serve` | uid `keel`; the unit grants no capability except `CAP_NET_BIND_SERVICE` | the TLS port (HTTP and SSE) and `/run/keel/core.sock` with peer-credential checks | Postgres over its unix socket; the privileged process over `/run/keel/agent.sock` (only while `host` is loaded); plugin processes over their stdio |
| `keel privileged` | root | `/run/keel/agent.sock`; a connection is accepted from uid `keel` and, for reads and the commands of the console, from root, checked with `SO_PEERCRED` ([13-cluster.md](13-cluster.md), "Who calls the agent") | nothing — it initiates no connection |
| `keel panel webmail` | uid `keel-webmail`; no capability, no network (`PrivateNetwork`), and the configuration, the sockets and the data of the kernel are closed to it | `/run/keel-webmail/http.sock`, in a directory only the group `keel` enters | dovecot over `/run/keel-mail/imap.sock`; postfix over `/run/keel-mail/submit.sock`, by way of the next one |
| `systemd-socket-proxyd` of `keel-webmail-submit.service`, while the client sends | uid `postfix`; no capability, no network, and the files closed to the client are closed to it | `/run/keel-mail/submit.sock`, which systemd opens for it and only `keel-webmail` may use | postfix over `/var/spool/postfix/private/keel-webmail` |
| a plugin | a separate uid `kp_<id>` per plugin, started by `privileged` | its stdio, JSON Lines | the `serve` process, over the socket `privileged` hands to it; its stderr is a pipe `privileged` reads into bounded `plugin output` records (see "Audit") |

The `serve` process is the kernel: the HTTP and SSE transports, the dispatcher, the Postgres
connection, the modules, tasks and the outbox. It holds the client side of the agent protocol as a
service: `HostExecutor`, registered by the `host` module and taken by a module handler through
`call.require::<dyn HostExecutor>()`.

The `privileged` process runs the operation catalogue under the `host` policy — `user`, `fs`,
`service`, `template`, `pkg`, `cron`, `quota`, `exec` — plus the `AgentOp` contributions of
product modules (libvirt for a VM product, ipmi for a data-centre product), and the `update`
policy, which knows one operation: install signed version X. Resources are addressed by
identifiers, not by paths; running something as another user is a re-exec of an internal
subcommand, never a credential change inside the process. Both are explained below.

A plugin has no access to `agent.sock`; whatever it does on the host goes through kernel functions
called under its own principal. Plugins are described in [05-modules.md](05-modules.md).

Local clients — `keel ctl` and `install.sh` — connect to `core.sock`. Peer credentials
on that socket yield a principal of level `owner`, whose call context records the transport as
`via: Socket` ([03-access.md](03-access.md)). The ctl socket is part of the kernel's transports
([02-functions.md](02-functions.md)). A client root starts gives up the rights of
root before it connects ([09-operations.md](09-operations.md)); the rule above against a credential
change inside the process is about `privileged`, which goes on as root.

So the arrows are: plugin → `serve`; plugin (stderr) → `privileged`; `ctl` and `install.sh` → `serve`; `serve` → `privileged`; `serve` → `keel panel webmail`.
Beside them only root at the console of the host, with `keel agent`, connects to the privileged
process, and the privileged process never initiates a connection. In a cluster it does not either: on
a node the service of the link, which is not root, calls the panel and carries its operations to the
same socket ([13-cluster.md](13-cluster.md)). The protocol is the same, and a module does not know
whether its server is local or remote (see "Cluster" below).

The `update` policy is driven differently from the `host` policy: the kernel does not call it over
`agent.sock`. It waits for tasks to drain, writes `update.request` under
`/var/lib/keel/`, and the path unit `keel-update.path` starts the privileged
subcommand under the `update` policy. That unit does one thing and does not read commands from the
request beyond the version to install ([09-operations.md](09-operations.md)).

## The privileged subcommand

### Units, sockets and files

| Item | Path or name |
|------|--------------|
| kernel unit | `keel.service` — `User=keel`, `NoNewPrivileges`, `ProtectSystem=strict`, `CAP_NET_BIND_SERVICE` |
| privileged unit | `keel-privileged.service` — root |
| update trigger | `keel-update.path` |
| mail client of the browser | `keel-webmail.service` — `User=keel-webmail`, `PrivateNetwork`, `ProtectSystem=strict` ([09-operations.md](09-operations.md), "The mailboxes in the browser") |
| way of its letters to postfix | `keel-webmail-submit.socket`, `keel-webmail-submit.service` — written by `keel panel setup mail` and not by the installer ([09-operations.md](09-operations.md), "Letters from the browser") |
| agent socket | `/run/keel/agent.sock` |
| policy | `/etc/keel/agent.yaml` |
| template overrides | `/etc/keel/templates/` |
| update request | `/var/lib/keel/update.request` |
| admitted peers | the account named by `--user`, `keel` by default, and root as the console of the host |

Products on one host share one agent, one socket and one policy file. What stays per product
inside the policy is the drop-in prefix `keel-<product>-` and the operating-system user prefix,
declared in a section per product; a request to the agent carries the `product` of the module
that made it, and the agent applies that product's section (see "Policy: agent.yaml").

### The update policy

Present on every installation, including one whose enabled products never touch the operating
system. The kernel writes the request; the root unit downloads `versions/<ver>`, verifies the
Ed25519 signature and the sha256 from the channel manifest, switches the `bin/current` symlink,
updates the unit files and restarts. `update rollback` works within a major version; a rollback
across a `contract` boundary is only possible with `--restore`. Anti-rollback is enforced by
`min_upgrade_from` in the channel manifest. The signing key stays offline; `previous_keys` are
compiled into the binary for key rotation. Before every update the kernel takes a logical dump of
the database over its own connection ([04-storage.md](04-storage.md)). The full sequence is in
[09-operations.md](09-operations.md).

### The host policy

`keel_host::MODULE`, module id `host`, is part of the composition of `keel`; it is loaded when an
enabled bundle names `host` in its `modules`, or when a bundle the binary carries, enabled or not, is
installed through it ([05-modules.md](05-modules.md#programs-a-product-needs)), which is so in every
binary with `containers`. Product modules that need the executor declare `requires: ["host"]`. While
`host` is not loaded the kernel never connects to `agent.sock`, `doctor` reports the agent as not in
use, and the privileged unit — always installed and running — serves the `update` policy only.
Everything that follows in this document is the host policy.

## Crates

### keel-host — the client side

`keel-host` is linked into the kernel process. It contains:

- the `HostExecutor` trait in `keel_host::api`. It is deliberately not part of `keel-sdk`: the
  public SDK knows nothing about hosts, and the cargo invariant "kernel does not depend on host"
  holds without exceptions. A module obtains the executor with `call.require::<dyn HostExecutor>()`;
  the registry freeze at start-up fails if a module requires the `host` service and no module
  provides it ([05-modules.md](05-modules.md)). Two host seams are outside `keel_host::api`, in the
  hidden `keel_sdk::system`, because the system modules may depend only on `keel-sdk`.
  `PluginLauncher` with `PluginProcess` is for the module `plugin` (create a plugin's account, spawn
  its process as that account and hand its stdio back, stop it), and `keel-host` provides it next to
  `HostExecutor`. `NodeLinks` goes the other way: whoever holds the connections of the nodes provides
  it, and `keel-host` takes it when it is there.
- the executor behind the trait. It sends an operation without a node, and one for the node the kernel
  runs on, over the unix socket `agent.sock`, and an operation for any other node through a tunnel
  that `NodeLinks` opens ([13-cluster.md](13-cluster.md#a-call-on-a-node)). The frames, the typed
  client and the code of the module are the same for both.
- the typed client API: `users()` (with `check(name)` and `remove(name, remove_home)`, which answers `home_removed`), `fs()`, `services()`, `pkg()`, `cron()`,
  `quota()`, `template()`, `exec()` (allowlisted), `policy()`, `op::<A, R>(name)` for
  product-defined operations and `stream::<A, R>(name)` for those made with `AgentOp::stream`;
  propagation of `request_id` and mapping of agent errors to i18n keys (`host.error.*`). A call
  goes through `host.on(Origin::new(product, principal, request_id))`: the caller names the
  product that owns it beside the principal and the request id it takes from the `Call` or the
  `AfterContext`, since a module crate belongs to one bundle and nothing in the SDK maps a module
  to the bundle that loaded it. `Local` opens one connection per request, which survives a
  restart of the privileged unit without reconnect logic, reads one answer line of at most
  16 MiB and checks its id. The client timeout is `timeout_seconds` of the section, 60 by
  default. The copies of databases, `host.postgres.dump`, `host.postgres.import` and the statements
  `dump` and `import` of `mariadb.exec`, are waited for 25 hours instead, longer than any limit
  `agent.yaml` accepts: the agent ends them at its own limit and answers, and a client that gave up
  earlier would report a failure of a copy that still runs. So are `host.home.read` and
  `host.home.write` of the file manager, while the first page of a site is given 10 seconds. A product operation that takes as long
  as its data is large, the packing and unpacking of a site among them, is asked for with
  `Host::long_op`, which waits the same, and bounds itself on the agent by
  `AgentScope::timeout(<tool>)`, the limit of that tool in `agent.yaml`. An agent that stops closes the connection,
  which ends the wait at once. An agent error surfaces in the call envelope as its key with the
  detail as the parameter `detail`, and the code follows the key: `host.error.policy` is `forbidden`,
  `args`, `render_failed`, `validate_failed`, `config_broken` (a job of `host.software.*` met a service
  whose configuration does not pass its check) and `unsupported` are `validation`, `not_found` is
  `not_found`, `busy`, `conflict`, `port`, `held`, `foreign` and `stopped` are `conflict`,
  `unavailable`, `no_space` and `download` (apt-get could not fetch what it needs) are `unavailable`,
  and any other key, a product operation's own included, is `internal`. The client adds
  `host.error.unreachable` (the socket is missing, refuses, or closes without an answer, which is how
  the agent turns away a peer it does not admit) and `host.error.timeout`, both `unavailable`; the agent
  answers `host.error.timeout` and `host.error.busy` itself, when a process it runs outlasts its limit of
  the `timeouts` section and at the answer limit of the operation ("Locks and the answer limit" below), so
  outside these long operations a limit above the client timeout is never reached by a caller that waits
  for the answer.
  The error of an operation that names a node also has the parameter `node`, and, unless it is the
  final answer of the agent, `outcome`, which tells whether the operation may be sent again
  ([13-cluster.md](13-cluster.md#what-an-error-means-for-a-repeat)).
  `Host::stream` answers the result of the operation and a `ByteStream` of `keel-sdk`, which reads
  and writes like any stream of tokio and says nothing about where the node is. The client timeout
  covers the opening alone: an open stream lives until either side ends it, and a call given up
  while it waits leaves no stream behind. An operation that opens no stream fails such a call with
  `host.error.frame` after it ran, and an executor that opens none answers `host.error.unavailable`.
- the `host` module, `keel_host::MODULE` — an ordinary `ModuleDef` with id `host`. It registers `dyn
  HostExecutor` as a service and reads its own section of `config.yaml` through `ConfigSection`:
  `socket` (absolute, default `/run/keel/agent.sock`) and `timeout_seconds` (1 to 3600, default 60).
  The attach hook only records them, so `keel backup` reaches the agent without starting any module;
  the socket is opened by the first operation, so a kernel with the module loaded connects only once
  a module calls. Since the dashboard of KeelPanel it registers `host.system.get` (admin, a get), `host.system.summary` (admin, a get over the same snapshot, so it never asks the agent again than `host.system.get` would and serves a stale snapshot the same way: the processor model and cores, memory, the disk of `/`, swap, the load averages, the uptime with the date of the boot in the caller's time zone and the number of processes, as texts in the caller's language through `Texts`, binary units with one decimal below 100, memory, disk and swap carrying a share for `x-ui.meter`, swap of zero saying "none"; the module contributes the stacked `props` card "System" over it) and
  three installation-wide series of `stats` in `percent`, sampled every minute: `host.cpu.busy`, the
  busy share of the processor ticks between two answers of `host.system.info`, `host.memory.used`
  and `host.disk.used` for the device of `/`. The series and the function share one snapshot: a
  sample older than 30 seconds asks the agent again, and concurrent callers wait for one call and
  share its answer or its failure, and a caller that is cancelled while it waits for the agent leaves
  the call to the next one in line. `host.system.get` answers `{ at, stale, system }` from that
  snapshot and asks the agent again when there is none or it is older than 150 seconds; when that
  call fails it answers the snapshot it has, or the failure while it has none, and after a failed
  call it does not ask the agent again for 30 seconds. `stale` is true when the last call failed or
  the snapshot is older than 150 seconds. The first sample of the processor after a start gives no
  point, nor does one whose counters went back (a reboot); a source the agent answered `null` gives
  none either, and a failed call fails the collector. The module does not require `stats`: without
  it the series are not sampled and the snapshot is taken by `host.system.get` alone. The rest of the `host.*` functions
  and streams it exposes for host-level screens (services, files, logs) is not fixed by this
  revision. The file manager is a product view over `upload` and `download` functions and their raw
  routes; a terminal and the screen of a machine are byte streams, opened by a function registered
  with `r.pipe`, as described in [02-functions.md](02-functions.md) and
  [08-frontend.md](08-frontend.md). Long operations run as tasks through the `tasks` module.

The socket the `Local` executor connects to is fixed by the directory layout:
`/run/keel/agent.sock` ([09-operations.md](09-operations.md)).

The `host` module also provides `keel_sdk::ProgramSetup`, over which the kernel installs the programs
a product needs ([05-modules.md](05-modules.md#programs-a-product-needs)). `preview` is the answer of
`host.software.preview` as it is. `start` is `host.software.install` of the whole program; when the
agent answers `host.error.busy` and the unfinished job of `host.software.list` installs that same
program, it answers the number of that job. `follow` reads `host.software.progress` into the task it
is given and waits out 60 seconds of an agent that does not answer, since a recipe may restart it.
A read of the progress that ends with `host.error.exec_failed` is repeated within the same 60 seconds,
here and in the look of `start` for the unfinished job: the restart also kills the `systemctl` the agent
is asking, and the failure of the job itself comes inside an answer, never as an error of the read.
`presence` reads `host.software.list` and says `partial` while an installation of the program still
runs.

### The addresses of the server

The `host` module knows which addresses the server has and which one visitors reach it at. It provides
`keel_sdk::ServerAddresses`: `list(db)` answers `ServerAddress { address, interface, outside, is_main }`,
the main one first, and `main_v4(db)` the first IPv4 of that list as visitors see it: `outside`, or the
address itself when there is none, an internal one too.

**What counts.** The kernel process reads the interfaces with `getifaddrs` on every call and asks no
agent. Left out are interfaces that are down, loopback, unspecified, multicast and link-local addresses,
and the interfaces of bridges and of the ends of containers and virtual machines, told by their names:
`docker*`, `podman*`, `br-*`, `veth*`, `virbr*`, `cni*`, `flannel*`, `cali*`, `cilium*`, `lxc*` and
`tap*`. A point-to-point interface counts only when the main address is on it.

**The main one** is the address saved in the setting `host.address.main` while the server still has it.
Otherwise it is the source address the kernel picks for a route outside, read from a UDP socket that is
connected and sends nothing; then the first public address, then the first of the list. An IPv4 address
always comes before an IPv6 one, and only an IPv4 one can be saved as the main one.

**The outside address.** Behind NAT the interfaces do not show the address visitors use, so an
administrator enters it: the setting `host.address.outside` maps an address of the server to the one
visitors see, both of the same family. An entry whose address left the server stays and works again when
the address returns. Both settings are written through `settings.set`, in the transaction of the call.

**Records that hold the old address.** The form of an address offers to replace the old one in the DNS
records when there are any. The `dns_record` module provides `keel_sdk::AddressRecords`: `count(db,
address)` and `replace(call, from, to)`; without DNS in the composition the form has no such box. `from`
is the address visitors saw before the change and `to` the one they see after it. Only A records, or AAAA
for IPv6, whose value is exactly `from` change, in the zones of every account, in the transaction that
saves the address. Where the name already has a record with `to`, the old record is deleted instead, so
no two are the same. The serial of a zone grows once, each record emits `dns.record.updated` or
`dns.record.deleted`, and each zone
is published after the commit as after an edit of a record. Zones transferred from another server and the
records of the name servers are not rows of `dns_record` and stay as they are.

`host.address.list`, `host.address.get`, `host.address.edit` and `host.address.main` are for
administrators; the list is the node `monitor/addresses`. A main address that is private, of
`100.64.0.0/10` or a unique local IPv6 one and has no outside address stands as `inside`, and the list
carries a notice that leads to its form. `host.address.options` and `host.address.options6` serve the
fields of other modules to every level: the addresses as visitors see them, IPv4 or IPv6, the main one
first. A caller below the administrator sees neither the address on the server in the hint nor an
internal address that is not the main one. An address of the family that is typed in, or that a form holds
already, is offered as another address, so a field is not limited to the list.

`dns.zone.create`, `hosting.site.create` and `containers.publication.create` use the options and fill in
the main address through a `defaults` function of their own. A call of `hosting.site.create` with `dnsZone`
and without `ip` takes the main address too, while `dns.zone.create` without `ip` leaves the records of
the template that need one out.

### keel-host-agent — the server side

`keel-host-agent` is what the `privileged` subcommand runs under the `host` policy: the socket
with the `SO_PEERCRED` check, the policy loader for `agent.yaml`, the built-in operation
catalogue, the `AgentOp` contributions of product modules, the journald audit and the
impersonation helper. The agent knows nothing about the database or HTTP. It is
compiled into the same binary, so the catalogue the kernel calls and the catalogue the agent
executes are always from the same build.

### Calling the agent from a module

```rust
let host = call.require::<dyn HostExecutor>()?;
host.on(Origin::new("dns", call.principal(), call.request_id()))
    .template("bind/zone.j2").vars(&vars).dest("zones", &file).validate("named.check").reload("named").apply().await?;
```

The dispatcher rule from [02-functions.md](02-functions.md) applies without exception: operations
on the operating system run only in `after_commit` or as a task. The write transaction never
waits for the agent. The `dns.zone.edit` handler in that document shows the pattern — the row is
saved inside the transaction, and `call.after_commit(...)` hands it to the provider that talks to
the host.

A stream is opened outside a transaction as well: opening waits for the agent. The caller owns the
stream from there, and dropping it closes it:

```rust
let (console, stream) = host
    .on(Origin::new("vm", call.principal(), call.request_id()))
    .stream::<ConsoleArgs, Console>("vm.machine.console", &args)
    .await?;
```

## The operation catalogue

The catalogue is typed: every operation has a name, a schema for its arguments and its result,
and a policy that constrains it. There is no "run this command" operation with free arguments.

| Family | What it does | Constraint |
|--------|--------------|------------|
| `host.user.*` | operating-system users: create, delete, which first locks the account and removes its crontab, has the products remove what they keep of it (see "Leaving accounts"), then ends every process the user's real uid owns (SIGTERM, then SIGKILL after 3 seconds, never pid 1, the agent or a uid outside the range) so `userdel` does not fail on a worker that outlives its reload; a `userdel` that still finds the user busy is tried again after 200 ms, up to five rounds in all (each round ends the processes first), and any other failure ends at once; the kernel side of the panel retries the whole `host.user.delete` up to six times with a pause of two seconds when it answers `host.error.exec_failed`, so that a concurrent reload of the user's pool gets the lock of the host in between, and since M5 `modify`, which runs `usermod` with a fixed vector to set one of the shells the policy admits, to lock (`--lock --expiredate 1`, so no key opens the account either) or to unlock | names under `user_prefix`; uid from the range allotted to the installation at install, named under the calling product's `user_prefix`; under `names: bare` the rules of "Account names and homes" instead of the prefix |
| `host.user.check` | whether a name can be given to a new account: `{ name }` answers `valid`, `reserved`, `account` (`free`, `ours` when its uid, and under `names: bare` its gid, lie in the range, `foreign` otherwise or when a group of that name lies outside it, `null` for a name that is not valid or reserved), `homes`, one `{ root, path, free }` per home root, `free` false as well for a home root that another uid owns or that others may write to, and `available`, true for an account that is ours or free with every home path free | reads `getent` and the home roots, changes nothing |
| `host.group.*` | groups | as for users |
| `host.fs.*` | files and directories | path policy from `file_roots`; writes go through a temporary file and rename |
| `host.template.apply` | render a configuration file from a `ConfigTemplate` | render → swap → validate → reload → rollback, the check running with the file in place; see "Configuration templates" |
| `host.service.*` | reload, restart, list, and since M5 start, stop and status | only units named in `services`, an entry carrying at most one `*` that stands for a version of digits and dots (`php*-fpm`), expanded over `systemctl list-unit-files`, which ends with status 1 and says nothing when no unit matches: that is no unit, so a server without PHP still tells the state of its other services, and any other failure of it is an error; `systemctl` is executed as a process, without D-Bus, so the binary stays a musl static build; start and reload take an optional check; a reload of a unit that is `inactive` and `disabled` or masked is left out and answers `reload: false`, and any other unit that does not reload is an error; stop and start take an optional `boot`, false by default, which makes them `systemctl disable --now` and `enable --now`, so the service also stays away from or comes back at the next start of the host, and a unit that such a stop leaves `failed` is cleared with `systemctl reset-failed`, so that a unit stopped on purpose never reads as one that broke; `keel-host` sends `boot` only when it is asked for, since an agent before 0.8 refuses it with `host.error.args`; status runs one `systemctl show --timestamp=unix` for `LoadState`, `ActiveState`, `MemoryCurrent`, `ActiveEnterTimestamp` and `UnitFileState` and answers `name`, `state`, `installed`, `memory` in bytes (`null` without accounting), `since`, the start in unix seconds (`null` unless active), and `enabled`, whether the unit starts with the host (`null` when it is neither enabled nor disabled, as a static one, or from an older agent). Whatever `services` lists, no unit of PostgreSQL is ever accepted or listed but `postgresql@17-clients`, the server for clients, which follows the program `postgresql` instead of `services`; see "PostgreSQL for clients" |
| `host.pkg.*` | packages: install, remove, get, refresh | `apt-get` with a fixed argument vector and `APT::Cmd::Pattern-Only=true`, each name taken as that package and never as a pattern or a trailing `+` or `-` action, and only a package of `packages.allow`; `changes` lists every requested package whose installed version moved, read from `dpkg-query` before and after; a removal is simulated first and refused with `host.error.policy` when it would take a package `postgresql*` along, since the database of the panel may run on it, or a package `mariadb-server*`, which an installation may not name either, since only `host.software.*` asks that server first; what an installation brings as a dependency is not looked at; install, remove and refresh answer `host.error.busy` while a software job is not finished |
| `host.software.*` | programs of a catalogue built into the agent: `list`, `preview`, `install`, `remove` and `progress`, the work done by a job in a unit of its own | the request carries ids of the catalogue only, never a package, a path or a command; `software` of the policy says which programs, and no section of the product is needed; `install` takes the optional `port`, 1024 to 65535, for `postgresql` alone; see "The software catalogue" |
| `host.postgres.*` | the server for clients: `cluster` and `login`, both without arguments | `cluster` answers `{ cluster }`, `null` when there is none, else `version`, `name`, `port`, `running`, `enabled`, `service` and `data_bytes`; `login` needs the program `postgresql` in the policy, sets a new random password for the role `keel` of that server and answers `host`, `port`, `socket` (the directory of the socket), `user` and `password`; see "PostgreSQL for clients" |
| `host.cron.*` | scheduled jobs on the host | drop-ins in `/etc/cron.d` under the product's `drop_in_prefix`, mode `0644`, written through a temporary file and a rename; a job runs an entry of `exec_allow`, never a command, as `keel` or as one of the product's own users, never as root; five fields or a nickname |
| `host.quota.*` | disk quotas | `setquota` and `repquota`; `host.error.unavailable` on a host without them |
| `host.system.info` | what the host is and how loaded it is, without arguments: `cpu` (`model` from `model name` of `/proc/cpuinfo`, `null` on arm64, which names none, and `cores`, the `processor` entries), `memory` and `swap` in bytes (`{ total, used }`, `used` being `MemTotal − MemAvailable` and `SwapTotal − SwapFree`), `disks`, one `{ mount, total, used }` per device (`st_dev`) among `/` and the `file_roots`, the first met kept, sized by `statvfs` as `df` sizes it (`used` is blocks less free blocks, `total`
is `used` and the blocks available to an unprivileged user), measured in one thread of its own,
which the answer waits for at most 2 seconds: while a measure has not returned, as on a hung network
mount, no other starts, and the answer carries the last measure that returned, or no disks before
the first, `load` (`{ one, five, fifteen }`), `uptime` in whole seconds, `processes` (the numeric entries of `/proc`), `node`, `kernel` (`/proc/sys/kernel/hostname` and `osrelease`), `os` (`PRETTY_NAME` of `/etc/os-release`, then `/usr/lib/os-release`), `arch` of the build and `ticks`, the `{ busy, total }` counters of the `cpu` line of `/proc/stat` (`total` the first eight states, the guests already inside `user` and `nice`; `busy` less `idle` and `iowait`), from which a caller takes the share between two answers | reads `/proc`, `/etc/os-release` and the roots of the loaded policy, runs no program and changes nothing; every source is parsed on its own and one that cannot be read or understood answers `null` (a host without `/proc` answers the disks and `arch`), never a failure; like `host.plugin.*` and the operations of the agent itself ([13-cluster.md](13-cluster.md#operations-of-the-agent-itself)) it is taken before the section of the product, so the `host` module sends it under the product `host`, which has no section |
| `host.policy.get` | how the section of the calling product names its accounts: `names` (`strict` or `bare`), `user_prefix` (`null` without one), `uid_range` (`{ from, to }` or `null`) and `home_roots` | reads the loaded policy, changes nothing |
| `host.exec` | run an external binary | only entries of `exec_allow`: a name runs without arguments, `name: [binary, arguments…]` with exactly that vector; with a `dest` the output goes into a fresh file of a root, created with `O_EXCL` and `O_NOFOLLOW`, owned by the calling uid with mode `0600` |
| `host.home.*` | list, mkdir, rename, remove, chmod, read and write in the home of a product's account, and `way`, whether nginx follows every link from the home to a document root | the account under `user_prefix`, or by the rules of `names: bare`, with its uid and gid inside `uid_range`; the path joined under the home and followed from there step by step, a parent, an absolute path or a link leaving the home answering `host.error.policy` before anything runs, see "A path in a home"; the work runs as that uid through `agent-exec --uid`, which starts the hidden worker `keel agent-home` from the policy's tool `keel` (`/proc/self/exe`), and the worker checks every path again, never follows a link at the last component and writes through a temporary; a transfer is staged in the root `transfer`, an upload only from a file the kernel's uid owns and a download owned by that uid with mode `0600` and bounded as "The size of a download" says; a mode is three octal digits; `way` takes no path but a `root` without empty levels, `.` and `..`, under `names: bare` the home lies directly in one of `home_roots`, and its answer is described under "Impersonation" |
| `host.plugin.*` | the process of a plugin: `account`, `spawn` and `stop`, built-in operations under the `plugins` section of the policy, sent by the kernel with the product `plugin` and the installation as actor | `account` creates `kp_<id>` (the `user_prefix` of `plugins` and the plugin id) through the code of `host.user.create`, uid and gid inside `uid_range`, home `/nonexistent`, shell `nologin`, and answers the existing account when it is there; `spawn` takes the plugin id and the run command, at most 64 arguments of at most 4096 bytes without a NUL, resolves its first word as a relative path canonicalised inside `<root>/<id>` to a regular file (an absolute path, a parent or a link leaving the directory answering `host.error.policy`), and starts `keel agent-exec --uid <uid> --policy <file> -- <program> <arguments>` from the tool `keel`, with a cleared environment, `/` as its working directory and a process group of its own; one end of a socket pair is the process's stdin and stdout, the other travels back with the answer `{ pid }` as `SCM_RIGHTS`, and when that answer cannot be sent the agent stops the process at once; its stderr is read by the agent (see "Audit"); at most 16 running and 16 ended processes are kept per plugin; `stop` sends `SIGKILL` to the process group of one pid or of every process of the plugin and answers how many were running and, for one pid, the exit code; a stop without a pid also runs `kill -s KILL -- -1` from the tool `kill` as the account through `agent-exec`, so a process that left its group ends too, and answers `host.error.exec_failed` with the output when that run exits non-zero for any reason other than `No such process` (nothing was left to kill); when the leader of a group ends, the agent kills what is left of the group while the ended leader still holds the pid (`waitid` with `WNOWAIT` and `WNOHANG` on Linux, checked again on every `SIGCHLD` and once a second, so a running process holds no thread) and reaps it afterwards, so the signal never reaches a group that reuses the pid; stopping the agent kills every plugin process |
| `mariadb.exec` | MariaDB statements from a fixed set: `database.create`, `database.drop`, `database.list`, `user.create`, `user.restore`, `user.password`, `user.drop`, `user.lock`, `user.unlock`, `user.list`, `user.secrets`, `grant`, `revoke`, `privileges.set`, `dump` and `import` | the statement rendered by the agent, never taken from a request; names under the product's `user_prefix`, or by the rules of "MariaDB names and the journal" under `names: bare`, at most 64 bytes of `[a-z0-9_-]`, quoted as identifiers and as `'name'@'host'`; underscores escaped in grants, where `_` and `%` are patterns; passwords escaped as literals after the script sets the session `sql_mode` to `STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_CREATE_USER,NO_ENGINE_SUBSTITUTION`, whatever the server's global mode, sent on stdin and redacted from a failure, which also drops the statement the client echoes: a password of 4 characters or more is masked in the client's text, and for a shorter one the client's text is withheld whole; the client always runs with `--sandbox`, `--binary-mode`, `--skip-force` and `--default-character-set=utf8mb4`, the dump with `--skip-comments`; a dump is sealed with its digest, and `import` loads only a dump of the root `dumps` the agent itself wrote and sealed, as an account of that database (see "Loading a MariaDB dump"); the agent keeps the journal `keel_agent.owned` of what it made in both modes and, under `names: bare`, acts only on what the journal names |
| `host.postgres.dump`, `host.postgres.import` | `{ database, dest }` and `{ database, source, size, access }`: one database of the PostgreSQL cluster of the accounts, `17/clients`, into a sealed dump of the root `dumps`, and back out of one; the dump answers `{ bytes, size }`, the bytes of the file and of the database, and the import takes that `size` to ask for room; `access` lists `{ login, write }`, the logins that get their rights back | only where the policy allows the program `postgresql` of the software catalogue; a name of at most 57 bytes, a lowercase letter and then `[a-z0-9_-]`, not `pg_…` and not a reserved one, whose database belongs to `<name>_owner`, a role that neither logs in nor holds a privilege; no statement, role or file of the cluster comes from the request (see "PostgreSQL dumps") |

### The software catalogue

`host.pkg.install` holds the lock of the host and has to answer within the time the client waits,
which an installation of a real program does not fit. `host.software.*` splits it: the operation
checks the request, writes a job down and starts a unit that does the work, and the caller asks for
its progress.

The catalogue is code (`crates/host-agent/src/software/catalogue.rs`), not configuration: `nginx`,
`php`, `vsftpd`, `mariadb`, `postgresql`, `bind`, `postfix`, `dovecot`, `mail`, `web`, `containers`, `guard` and `ssh`, each with the
release of Debian 13, its packages, its services, the modules it has and whether the agent installs and
removes it. This revision installs and removes `mariadb` (see "Installing and removing MariaDB"), the
server for clients of `postgresql` (see "PostgreSQL for clients"), installs and never removes
`containers` (see "Installing containers") and `guard` (the package `nftables`, see
[17-guard](17-guard.md)), `bind`, `vsftpd`, `mail`, `web` and `ssh` (see "Installing DNS,
FTP, mail and the web server") and installs and removes modules of PHP: `bcmath`, `curl`, `gd`,
`imagick`, `intl`, `mbstring`, `mysql`,
`pgsql`, `redis`, `soap`, `xml` and `zip`, each through its default package `php-<id>`, which brings
`php<version>-<id>`. `opcache` is `php<version>-opcache`, which PHP-FPM depends on, so it is never
removed. The version is that of the installed `php-fpm`, and without that package the newest
`php<version>-fpm`.

| Operation | Arguments | Answer |
|---|---|---|
| `host.software.list` | none | `{ job, programs }`: the id of the job that is not finished or `null`, and per program `id`, `title`, `release`, `state` (`installed`, `partial`, `foreign`, `absent`), `reason`, `version`, `packages` (`{ name, version }`), `services`, `installable`, `removable`, `allowed`, `missing` and `modules`, each module with `id`, `installed`, `version`, `installable`, `removable`, `allowed` and `missing`; all of it from one `dpkg-query` |
| `host.software.preview` | `{ program }` | what an installation would do, and nothing is changed: `program`, `state`, `allowed`, `missing`, `system` (`{ id, version, fits }` from `/etc/os-release`, `fits` on Debian 13), `packages` (`{ name, version }` of everything apt-get would unpack, dependencies included), `download` and `disk` in bytes, `facts`, and `refusal`, `{ key, detail }` or `null` |
| `host.software.install`, `remove` | `{ program, modules }`, and `port` for the installation of `postgresql` | `{ job }` at once |
| `host.software.progress` | `{ job, from }` | `action`, `program`, `modules`, `state` (`running`, `done`, `failed`, `interrupted`), `started`, `elapsed`, `steps` (`check`, `packages`, `configure`, `start`, each `pending`, `running`, `done` or `failed`), `waiting` (`{ pid, name }` of the program that holds the package system), `space` (`{ needed, free }` in bytes), `error` (`{ key, detail }`) and `log`, whole lines from the byte `from` on, at most 64 KiB, with `next`, the offset to ask from, and `more` |

`missing` is `{ key, add }`: the key of `agent.yaml` and what it lacks, `software.allow` or
`packages.allow`, and for `mariadb` after those `services` or `exec_allow`. A program that
`software.deny` names has `{ key: "software.deny", add: [], remove: [<id>] }` instead: root takes the
name out, nothing is added. A package that dpkg left
half-installed or not configured makes its program `partial`. The packages of `postgresql` alone,
which `packages` shows, leave it `absent`: the panel keeps its own database in a cluster of that
package, so only the cluster for clients (`17/clients`, the service `postgresql@17-clients`) makes
the program `installed`. A cluster in its place that the agent did not make or that was changed by
hand is `foreign`, and `reason`, `null` in every other state, says what is wrong with it: files are
there, so the panel must not take the program for a removed one. `mariadb` goes by its server: the
client alone leaves it `absent`, and a server without the client, or one whose installation or removal
is not finished, is `partial`.

The preview takes at most 15 seconds in all, and on `postgresql` the look at its cluster on top. A
program the policy does not allow is not looked into further: `packages` is empty and the rest `null`.
The sizes come from `apt-get --simulate` and `--print-uris` over the lists on the disk, since a preview
refreshes nothing. What cannot be told in time or at all is `null`, `download` and `disk` first, with a
line in the journal of the agent, and is no `refusal`: the job refreshes the lists and judges for
itself. `containers` is `installed` only when the check of its setup says so: without an answer of the
check a server whose packages and policy look whole is `partial`, since its services are not known.

These operations are taken before the section of the product, since a product whose program is not
installed yet may have none; the `product` of a request is a name the panel sends, and what decides is
`software` of the policy alone. They take no part in the lock of the host; an object of their own keeps
two requests from starting two jobs. A request that comes while a job is not finished answers
`host.error.busy` with the id of that job. What this revision does not install or remove answers
`host.error.unsupported`, a module without PHP on the host `host.error.not_found`.

**The job.** The agent keeps jobs in `/var/lib/keel-software` (the tool `software_dir`), which it
creates as `root` with mode `0700`, outside `/var/lib/keel`, which belongs to `keel`. Every use
opens it without following a link and refuses it when it belongs to another uid, when its group or
others may write to it, or when its parent may be written by others without the sticky bit. A job is
three flat files with mode `0600`: `<id>.job.json`, what to do and who asked, `<id>.state.json`, and
`<id>.log`; they are opened below that directory without following a link, checked for their owner
and mode, and the records are replaced by a rename after `fsync`. An id is 16 hexadecimal digits of
the agent's making. The last 20 finished jobs are kept.

**The unit.** `systemd-run --unit=keel-software` starts the hidden subcommand
`keel agent-software --policy <file> --job <id>` of the same binary as root, outside the unit of the
agent, so a restart of the panel or of the agent does not touch it. The fixed name makes systemd
refuse a second one. `RuntimeMaxSec` is twice the limit of `apt_get` (taken as at least 1800
seconds, since a kill in the middle of dpkg is worse than a long wait) and 20 minutes. A job that
has no result while its unit is not active, after a reboot, a stop or the time limit, reads as
`interrupted` with `host.error.interrupted`; the agent writes that down when it first sees it.

**A record that cannot be read.** The detail of an error is cut to 4 KiB and a record over 256 KiB,
the most the agent reads, is not written. A record that still cannot be read counts as missing: with
the unit active the host stays busy, without it the job is over, so a spoiled file never keeps
`host.software.*` and `host.pkg.*` refused.

**The steps.** The worker checks the job against the catalogue and the policy again and starts no
job twice.

1. `check`: the check of the PHP-FPM configuration, as in `configure`, for the version the job
   changes and for each one that runs, before any package is touched: the trigger of the Debian
   package restarts PHP-FPM, and one with a wrong configuration would stop and not come back. A
   failure ends the job with `host.error.config_broken` and the text of the check. While dpkg holds
   unfinished packages of PHP, a check that cannot run at all, and a failed one of a PHP-FPM that is
   not among those noted as running below, are lines of the log only, else a repeat could not repair
   an interrupted installation.
   Then `dpkg --configure -a` with `--force-confdef --force-confold`, which finishes what an earlier
   run left; `apt-get update` for an installation, a failure or a timeout of which is a line of the
   log only, until apt-get then finds no plan with the lists on the disk, which ends the job with
   `host.error.download`; `apt-get --simulate`, where a removal of any package that was not asked for, or an
   upgrade of one outside the program, ends the job with `host.error.conflict` and the names (new
   dependencies, the packages of the program's own family and the repair of a broken package are
   allowed); and the space from `--print-uris` against what is free
   for `/var/cache/apt/archives` and `/usr`, with 100 MB to spare, else `host.error.no_space`.
2. `packages`: `apt-get install` with `DEBIAN_FRONTEND=noninteractive`, `--no-install-recommends`,
   `--no-remove`, `--fix-broken` and `--force-confdef --force-confold`, or `apt-get remove` with
   `APT::Get::Purge` and `APT::Get::AutomaticRemove` off, whatever the configuration of apt says;
   then dpkg is asked whether the result is there. When a package of the order itself, one of the
   program or of a module that was asked for, is half installed, as a removal cut in `postrm` leaves
   it, or marked as to be reinstalled, `--reinstall` is added to the plan, the space and the
   installation: apt-get calls such a package the newest version and otherwise leaves it without its
   files. That call names only such packages and missing ones. Any other torn package, a dependency
   among them, is not repaired and ends the job with an error that names it when apt-get or dpkg runs
   into it. A package that is unpacked and not configured is configured by `dpkg --configure -a`
   before or by apt-get itself, and is not named, since with `--reinstall` apt-get looks for an archive
   of it that it did not fetch and fails. What to name is read from dpkg anew before each try, since
   whoever held the package system may have finished the packages; when nothing is left to do, apt-get
   is not run.
3. `configure`: for PHP the check `php<version>-fpm.test` of the policy, or `php-fpm<version> -t`, of
   the version the job changes and of those that run. Another installed version with a wrong
   configuration is a line of the log.
4. `start`: `try-restart` of the PHP-FPM units that are active, which leaves alone one that was
   stopped a moment before, and `restart` of those noted as running that are `failed` or still
   starting. Only units that `services` of the policy admits are restarted; of the others an active
   one is a line of the log, and one that is `failed` or still starting ends the job with
   `host.error.policy`.

Three of these act on the whole server and not on the program alone: `dpkg --configure -a` finishes
every package any earlier run left unfinished, `apt-get update` refreshes every source, and
`--fix-broken` lets apt-get repair what is broken, within what the plan allows.

**What runs and what is stopped.** Before the packages the worker reads `ActiveState` and
`UnitFileState` of each PHP-FPM unit and writes into the state of the job which units run and which
are stopped. `active`, `failed` and every state in between count as running, only `inactive` as
stopped. At the end, whether the job succeeds or fails:

- A unit noted as stopped that runs is stopped again and its count of starts reset, since the trigger
  of the Debian package starts a PHP-FPM that is enabled and stopped. It is left running when it
  became enabled while the job ran, which is somebody turning it on, and when `services` of the
  policy does not admit it, which is a line of the log.
- A unit noted as running that is `failed` or still starting is started again when its configuration
  passes the check. One that became `inactive`, or disabled without being active, while the job ran
  was stopped by somebody and stays so.

A unit started by hand while the job ran, without being enabled by that, cannot be told from one the
trigger started and is stopped again.

A worker that is killed, or that could not put a unit back, leaves its lists to the next job of the
same program, which takes over only what the host still bears out: of the stopped units those that
are `inactive` now, of the running ones all but those `inactive` with a unit file that is disabled or
masked, and neither for a version of PHP that is not installed any more. Every other unit is noted
afresh. The count of starts systemd limits is reset before a restart, so a series of jobs does not
leave the unit refused.

A program with a setup of its own, such as a cluster of PostgreSQL, adds its work to `configure` and
`start` and its typed values to the job; the steps stay the same four.

A failure of apt-get whose errors say that something was not fetched ends the job with
`host.error.download`, and with `host.error.exec_failed` when the disk was full; every other failure of
apt-get is `host.error.exec_failed`.

While another program holds the package system the worker tries again every 2 seconds for 5 minutes
in all, names the holder in `waiting`, and then ends with `host.error.busy`. It does the waiting
itself and not through `DPkg::Lock::Timeout`: `apt-get update` and `dpkg` do not know that option,
and the plan is checked again before each try, since the holder may have changed what it was made
for. A job and `host.pkg.*` therefore never write at once: the latter is refused while a job is not
finished, a job started during the latter waits for it, and dpkg's own lock stands behind both. What
a job can disturb is a check that runs at the same moment, such as `php-fpm -t` inside
`host.template.apply` while the files of PHP are being replaced; that operation rolls back and
answers `host.error.validate_failed`, and a repeat passes.

A finished job may be repeated: when dpkg says that everything is as asked, no apt-get runs.

**Installing containers.** The program `containers` has a recipe instead of a list to install: the
command `keel containers setup` of the same binary ([15-containers.md](15-containers.md)), which finds
or chooses the engine, writes the section `containers` into `/etc/keel/agent.yaml` and turns the
services on. The request is `{ "program": "containers" }`. A field `packages`, `path`, `shared_ids` or
`engine` is `host.error.args`, and so is a module or a port. The agent runs the program it runs itself,
or the tool `keel` of the policy, with three fixed argument vectors, a cleared environment and no terminal,
so the command never asks and answers itself with `shared_ids: refuse`. The steps are these:

1. `check` begins with `keel containers setup --check --json`, which changes nothing and answers one
   JSON value of at most 16 KiB with `found`, `packages`, `changes` and `refusal` among its fields. A
   refusal ends the job before `dpkg` or `apt-get` runs, with the words of the command and a key of the
   agent: `host.error.policy` for `policy`, `policy_not_plain`, `section`, `policy_layout`, `new_policy`
   and `no_uid_range`, `host.error.unsupported` for `not_debian`, `host.error.unavailable` for
   `no_docker`, `host.error.foreign` for any other. The answer names the packages that are missing.
   Only names of the catalogue are taken, `podman`, `catatonit`, `crun`, `netavark`, `aardvark-dns`,
   `uidmap` and `nftables`; any other ends the job with `host.error.conflict`, so no text of an answer
   reaches apt-get. A binary built without the product `containers` has no such command and ends the job
   with `host.error.unsupported`. The rest of the step is that of every program, but when packages are
   to be installed the same check runs again after `apt-get update`, since what it reads from the
   package lists may differ once they are fresh: a refusal then ends the job in the same way, before
   apt-get installs anything. The job installs what either check named: `dpkg --configure -a` ran
   between the two, and a check that finds PHP-FPM finished by it no longer names the modules an
   interrupted installation did not reach.
2. `packages` installs the missing ones, and nothing when none is missing. When `podman` is among them,
   `keel containers setup --close-storage` runs before apt-get and makes or closes the storage of Podman
   for root alone, so that it is closed before the first start of Podman. When it refuses, nothing is
   installed.
3. `configure` runs `keel containers setup`, for at most 5 minutes. It ends with a restart of
   `keel-privileged.service`; the job runs in its own unit and goes on, and the agent that started again
   answers for it by its id.
4. `start` runs the check again: one that refuses, or still names a change, fails the job.

A repeat after a failure at any step starts with the check and does what is left. The command is run
again even when the check names no change, since an earlier job may have ended before the restart that
makes the agent read the new section. The program is `installed` in `host.software.list` with an engine,
`podman`, `docker.io` or `docker-ce`, and the section in the policy the agent has loaded, `absent` without
both, and `partial` otherwise. In a preview its `state` comes from the check, `facts` is the answer of
the check as it is, and `refusal` carries the key of the command, such as `two_engines`, unless the check
could not be run, which has a key of the agent. The engine is never removed from here: with it would go
containers the panel did not make.

**Installing DNS, FTP, mail and the web server.** `bind`, `vsftpd`, `mail` and `web` are installed
the same way, by the commands their products already give root: the request names the program and nothing else, and the
steps, the bounds and the keys of a refusal are those of `containers`. `mail` is `postfix` and
`dovecot` together, since a mailbox needs both, and `web` is nginx and PHP, since a site needs both.

| Program | Packages | `check` and `start` | Before `packages` | `configure` |
|---|---|---|---|---|
| `bind` | `bind9`, `bind9-utils`, `bind9-dnsutils` | `keel dns setup --turn-on --check --json` | | `keel dns setup --turn-on` |
| `vsftpd` | `vsftpd`, `libpam-pwdfile` | `keel panel setup ftp --turn-on --check --json` | | `keel panel setup ftp --turn-on` |
| `mail` | `postfix`, `dovecot-core`, `dovecot-imapd`, `dovecot-lmtpd`, `rspamd` | `keel panel setup mail --turn-on --check --json` | `keel panel setup mail --before-packages` | `keel panel setup mail --turn-on` |
| `web` | `nginx`, `php-fpm` and `php-` with `curl`, `gd`, `intl`, `mbstring`, `mysql`, `xml`, `zip` | `keel panel setup web --turn-on --check --json` | | `keel panel setup web --turn-on` |
| `ssh` | `openssh-server` | `keel panel setup ssh --check --json` | | `keel panel setup ssh` |

`ssh` is the access of the accounts of the sites over SSH ([09-operations.md](09-operations.md)), and
nearly every server has its package before Keel comes. So the package alone does not make it `partial`: it
is `absent` while the server has neither the rules of Keel for sshd nor the class `access`, `installed`
with the package, the rules, the class and no mark that sshd has yet to read them, and `partial` otherwise.
A build without the feature `access` of `keel-panel` has neither the command nor the program in the
catalogue; no release carries them yet. sshd looks the groups of a name up in the system, so it cannot be
asked about a name that is not there: on a server without accounts of the panel the setup asks about one
with a copy of the rules that take everybody.

`--before-packages` answers the questions the package of Postfix asks and masks `rspamd.service`, so
that the package of rspamd does not start the filter of the distribution; a package that is there
already is left alone, its service included. That Dovecot came with this job and not from somebody
else is read from the history of apt ([09-operations.md](09-operations.md)). A command that finds a
configuration Keel did not write refuses in the check, before `dpkg` or `apt-get` runs. A `php-fpm`
that stands for a version Keel does not run sites on may show only in the refreshed lists, and then
the second check refuses, before any package is installed. `installed` means that every package is
whole: whether the configuration is in place is known to the check alone, and Keel does not run it for
every read of a list. `bind` also needs the index `keel-dns-zones.conf` in `/etc/bind/keel` or in the
root `named` of the policy, and is `partial` without it, so a BIND that root installed by hand is
offered for finishing. The installer, `keel dns setup` and the manual way that came before them all
make the index, and no package does. `mail` also needs one of two marks in `/etc/keel-mail-filter` and
one of two in `/etc/postfix/keel`, and is `partial` while a pair is missing: `ready`, the signer of the
mail that the programs of the server send is set up, or `own-filter`, that mail goes through a filter of
the server and keel does not sign it; `submission-ready`, the mailboxes send from mail programs, or
`own-submission`, another submission or a filter of the server is there and keel adds none
([09-operations.md](09-operations.md)). Where the binary carries the mail client of the browser,
it also needs `turned-off` in `/etc/keel-webmail`, root has turned the client off, or two marks there: `ready`, and
one of `sends` and `reads-only`, which tell whether the mailboxes send from the browser.
The setup writes each mark after the work it stands for. So a server whose mail an earlier release set
up is offered for finishing, also when root has installed rspamd there, and so is one whose setup was cut
short. The agent only looks whether the file is there and reads nothing of the configuration; when it
cannot tell, it logs that and takes the program as prepared. `web` is
`installed` with nginx and any PHP-FPM, whatever modules PHP has, since a module may have been removed
on purpose. None of the four is removed from here.

The policy knows `mail` by its own name and by its two parts: `software.allow` takes `mail` or both
`postfix` and `dovecot`, so a file written before `mail` existed needs no change, and `software.deny`
with any of the three names refuses it. `rspamd` is a package of `mail` and no program of its own. The
untouched `packages.allow` of an earlier release does not name it and still allows `mail` whole, as
every untouched list allows the whole catalogue; a list root has shortened allows `mail` again once
root adds `rspamd` to it. `web` goes by its parts `nginx` and `php` the same way.

The agent never writes the policy itself, and one job runs at a time, so two installations from the
panel do not write `agent.yaml` together. A `keel containers setup` that root runs by hand in the same
moment and that of the job take turns by a lock in `/run`
([15-containers.md](15-containers.md#15-the-section-of-agentyaml)).

### Resource identifiers instead of paths

An operation accepts an identifier of a resource, and the agent validates that identifier by its
own rules. It does not accept an arbitrary path or an arbitrary argument vector, whether the
operation comes from the built-in catalogue or from a product `AgentOp`. The rules are:

- path prefixes: a product may create and change only its own files in include directories,
  `conf.d/keel-<product>-*`; the target of a file operation is a `file_roots` key plus a name, as in
  `"dest": { "root": "zones", "name": "keel-dns-a.org.zone" }`;
- unit name patterns: only the services listed in the policy;
- a uid range allotted to the installation at install time: users are created inside it and
  impersonation is possible only for uids inside it;
- an account of a product is known by its `user_prefix`, or under `names: bare` by a uid and a gid
  inside that range and a name outside the reserved list (see "Account names and homes").

The M4 acceptance test for this rule is explicit: an operation outside `file_roots` is rejected by
the agent and appears in the audit ([../plan.md](../plan.md)).

### Product operations: AgentOp

The catalogue is extended by modules, not by editing the library. A product module contributes an
`AgentOp` — a name, the schema of its arguments and its result, a handler, and a policy class:

```rust
r.contribute(AgentOp::new::<VmCreateArgs, VmRef>("vm.libvirt.create", ops::libvirt_create).policy("vm"));
```

The operation is compiled into the same binary and executed by the agent. A VM product
adds libvirt operations, a data-centre product adds ipmi operations, and neither touches
`keel-host`. A module calls a product operation through the same executor:

```rust
host.op::<VmCreateArgs, VmRef>("vm.libvirt.create", &args).await?;
```

Product operations follow the same rules as built-in ones: typed arguments, in which an unknown
field is an error whatever attributes the product's type carries (a flattened field, a map value
and an enum tagged internally or left untagged are not checked), resource identifiers
rather than free paths or argument vectors, a policy class the agent checks the call against, and
a journald record per call. The policy class (`vm` in the example) is the name under which the
policy constrains the operation: the product's section of `agent.yaml` grants it under
`classes`, a map from class to a free-form section the agent hands to the handler, as in
`demo: { drop_in_prefix: keel-demo-, classes: { note: { root: notes } } }`; the handler resolves
files through the same `file_roots` rules as `host.fs`, and the journal line carries `class=`.
An operation made with `AgentOp::new` changes the host as a whole. One that changes nothing is made
with `AgentOp::read`, one that copies the files of a home with `AgentOp::in_home` (see "Operations in
a home"), and one that changes a single object with `AgentOp::on_object`, which takes the function that
names the object:

```rust
AgentOp::on_object::<StartArgs, Started>("vm.machine.start", |args| args.id.to_string(), ops::start)
    .policy("vm")
    .answers_within(Duration::from_secs(120))
```

An operation whose answer is a channel of bytes, such as the screen or the serial port of a machine,
is made with `AgentOp::stream`. Its handler returns the result and an `AgentStream`, made from a
connected unix socket or from the descriptor of one that a library already opened:

```rust
AgentOp::stream::<ConsoleArgs, Console>("vm.machine.console", ops::console).policy("vm")
```

Opening a stream changes nothing, so the operation takes the access of a read and no lock of the
host; its class, its limit and its journal record are those of any other operation. The agent closes
a stream nobody can receive: its handler returned after the limit, or the answer did not reach the
client. The agent marks the stream close-on-exec, but the handler still opens it with that flag where
the library allows, because the agent may start another process before the handler returns.

`keel-host-agent` cannot depend on `keel-sdk`, whose database types would enter the agent's
graph, so the agent has operation and template types of its own and `keel privileged` adapts the
contributions of the frozen registry of every product the binary carries to them.

### Locks and the answer limit

What an operation waits for before it starts follows from what it works on: the objects it names, a
place among the calls that may run at once, and the lock of the host.

| Operation | Objects | Place | Lock of the host |
|-----------|---------|-------|------------------|
| a read: `get`, `list`, `check` and `status` of the catalogue, `host.fs.read`, `host.policy.get`, `host.system.info`, `host.node.facts`, `host.software.preview`, `host.software.progress`, `host.postgres.cluster`, `AgentOp::read`, `AgentOp::stream`, and `host.panel.seen`, which changes nothing but the record of the agent itself | none | one of 8 of that operation, whichever product sends it | not taken |
| `AgentOp::on_object` | its key under its policy class | one of the 64 all changes of objects share | not taken |
| `AgentOp::in_home`, such as `hosting.backup.pack` and `unpack` | every directory it names | one of the 64 | not taken |
| `host.home.way` | the account | one of 8 of the operation | not taken |
| `host.home.read` and `write` | the copies of the account | one of 8 of the operation | not taken |
| `host.software.install` and `remove` | one they share | one of the 64 | not taken |
| `host.postgres.dump` and `import` | the PostgreSQL database | one of the 64 | not taken |
| `dump` and `import` of `mariadb.exec` | the MariaDB database | one of the 64 | for the check of the name alone, not for the copy |
| `database.create` and `database.drop` of `mariadb.exec` | the MariaDB database | none | to the end |
| `host.fs.remove` with `recursive` | the directory it removes, such as the maildir of a deleted mailbox | none | to the end |
| `host.user.delete` | the home and the copies of the account | none | to the end |
| every other operation of the catalogue, the other statements of `mariadb.exec` and `host.postgres.login` among them, and `AgentOp::new` | none | none | to the end |

The operations of the catalogue share the lock of the host because they meet on it: a check such as
`nginx -t` reads the whole configuration, and accounts live in one file. The software operations
only start or refuse a job, and a copy of a site or a database runs far longer than another request
waits, so none of them holds the rest of the host. The price is that an operation on the whole host
does not wait for a copy. A restart of MariaDB or an installation of software during a restore
breaks the import. PostgreSQL loses nothing by that, since its import fills a copy beside the
present database, but MariaDB loads into the database itself, which then stays part old and part new
until the restore is repeated.

An operation takes its objects first, then its place, then the lock of the host, never in another
order. It takes several objects in one step when all of them are free, and holds none of them while
it waits. So no two operations wait for each other, and one that waits for an object holds nobody
back. Everything is given back when the operation returns, after an error and a panic as well.

A product declares an object only for work that meets nothing else, such as starting one machine. The
key is computed by the agent from the decoded arguments, never sent by the kernel, so two spellings
of one value give one key; bringing equal values to one form, as with letter case, is up to the
function. A key is 1 to 256 bytes. A read may see the moment between two steps of a change beside
it, so a handler of a read expects an entry it listed to be gone.

These refusals are answered at once, without a wait: a product without a section, an operation the
agent does not know, a class not granted, arguments that name no object, and the names, the roots and
the program of a copy, a removal or a deletion that takes an object. The rest of the policy and of the
arguments is checked when the operation has its turn. What can change meanwhile is checked again after
the wait, and what a handler of a product checks itself is checked only then.

`host.user.delete` looks the account up, waits for its home and its copies and looks again under the
lock of the host. When the home in `passwd` is another one by then, it gives everything back and waits for the
new one, within the same limit; when the account is gone, it answers `removed: false`, once the
crontab of that name and what the products kept of it are removed.
`host.user.modify` changes the shell and the lock of an account, never its home or its uid, so it
names no object. Neither do the rest of `host.home.*` and of `host.fs.*`: a copy walks the tree by
descriptors, and an operation of the file manager is one more change by the client, whose own
processes work beside the copy anyway. A directory the client makes while a restore is about to make
the same one is entered as it is; a link or a file that appears there at that moment fails the
restore.

`host.home.read` and `host.home.write` copy one file between a home and the root `transfer` and take
as long as the file is large, so they hold an object of their own, the copies of the account. An
account has one such copy at a time, the next waits for it, and everything else goes on beside it: the
host, the copies of other accounts, and a backup of the same home, which holds the home and not the
copies. The deletion of the account waits for a copy that runs, holding nothing meanwhile, and a copy
that comes during the deletion waits for its end and finds no account. A suspension does not wait:
the lock and the shell it changes say nothing about a copy that has begun. No operation gives an
account another name, uid or home.

`host.home.list` works as a process of the account, and `host.user.delete` first ends every process
of the account and then runs `userdel`, which refuses while one is left. So the two exclude each
other by a lock of the accounts, which both take last: a deletion waits for the lists that run, and a
list that comes later waits for the deletion. `host.home.way` works as a process of the account too, but
does not take that lock: it keeps what it holds until its process is gone, which has no limit, and such
a wait must not hold up the deletion of any account. A deletion ends a look as every other process of
the account. The start of a job of an account takes the lock beside the lists and without a wait, see
"A job of an account".

Every call is answered within its limit, which covers the wait and the work:

- the operation did not start in time: `host.error.busy`. Nothing was done;
- it started and has not returned: `host.error.timeout`. It goes on and keeps what it holds until it
  returns, since its work cannot be taken back halfway, and the end is written to the journal as
  `outcome=returned_late` with the `result` and the time it took. The same key answers a process
  that was killed at its own limit, where the operation is over; in both cases the caller does not
  know how much was done, and the detail tells the two apart.

The limit is `answer_seconds` of the `timeouts` section, by default the longest limit of a process
plus a minute, so with the shipped policy 3660 seconds; `answers_within` gives a product operation
its own. The copies of databases and the packing and unpacking of a site are answered within 24 hours
30 minutes whatever the policy says: above the longest limit a process may have, and below the 25
hours the client waits for them, so that a copy that waits for its object is not cut and its end is
heard. A copy of a PostgreSQL database waits for less, see "PostgreSQL dumps". The kernel's client
waits 60 seconds by default for the rest, less than their limit, and closes the connection of a call
it gives up on: one that still waits is dropped and never runs, one that has begun goes on to its end
([13-cluster.md](13-cluster.md#a-caller-that-has-left)). A client keeps its sending half open until
it has the answer: that half alone, once closed, counts as leaving for a call that waits, and changes
nothing for a call that had nothing to wait for. `host.plugin.spawn` and `host.plugin.stop`
have no limit and wait for nothing. An agent that is told to stop waits for the operations that run,
as long as systemd lets it, and drops the calls that still wait.

### Operations in a home

An operation of a product that copies the files of a home is built with `in_home` and names the home
it works in:

```rust
AgentOp::in_home::<SiteArchive, Contents>(
    "hosting.backup.unpack",
    |args| {
        args.mailboxes.iter().fold(AgentHome::new("homes", &args.home), |home, mailbox| {
            home.and("maildirs", &mailbox.maildir)
        })
    },
    unpack,
)
.answers_within(Duration::from_secs(24 * 60 * 60 + 30 * 60))
.policy("backup")
```

The first word of `AgentHome::new` is the key of the class section that holds the file root,
`homes: www` here, and the second is the name of the home in that root. `and` names a directory
beside the home in the same two words, for an operation that also needs that directory to stay: a
restore writes the mail of a site, so it names the home and every maildir, while a backup names the
home alone and passes over a maildir that is gone. The agent resolves each pair by the rules of the
policy, and these directories are the objects of the operation. They keep out only the operations
that name the same ones; the client's own processes and `host.home.*` go on working in the home. The
handler must therefore open the directories through the same keys, stand changes in them at any
moment and rely on nothing the lock of the host keeps still.

A class the product does not have, arguments that do not parse and a directory the policy refuses
are answered at once; what the handler checks itself, such as the name of the archive, it checks
when it runs. `AgentOp::access` tells what an operation asks for: `AgentAccess::Home` for one built
with `in_home`, `AgentAccess::Host`, the lock of the host, for one built with `new`. For the console
of the host an operation in a home is a change like any other.

### A path in a home

The agent runs as root and the links in a home are the client's, so an answer about a path must not
tell what lies outside the home. The agent follows the path itself, one name after another and each
from the open directory above it, so a directory replaced by a link meanwhile is not followed. A link
may lead up and down again or name the home from `/`, as `passwd` or the filesystem spells it, as
long as every step stays on the way to the home or inside it. The first step that does not ends the
walk with `host.error.policy`, without a look at what is there: a path through a link that leaves the
home gets that one answer whether its target exists or not, and so does a link that leaves the home
and comes back another way. `host.error.not_found` therefore always speaks of a name inside the home.

### The size of a download

`host.home.read` copies a file of a client into the root `transfer`, a volume it may share with the
databases, the mail and the sites, and the copy belongs to no account, so no quota holds it. Two
bounds do. A file larger than `downloads.file_mb` of the policy is refused, and so is one that would
leave the volume of the copy less than a tenth of its size free, where that tenth counts as at least
1 GiB and at most 20 GiB.

The agent holds both itself. The worker, which runs as the account, only reads the file and sends its
bytes, nothing but them, into a pipe; the agent writes the copy and counts what it has received, and
at the bound it ends the worker, however much that still sends. It asks the volume for its free space
before the first byte and again every 8 MiB, so copies that run side by side, and whatever else fills
the volume meanwhile, cannot pass the second bound together. Zeros count like any other byte, since
the client receives the holes of a sparse file too, and take no room: 64 KiB of nothing but zeros stay
a hole in the copy. An end of the stream is the end of the file only when the worker then exits
without an error, and a worker that is silent or slow is killed at the limit of the tool `keel`.
Whatever goes wrong, the part is removed, and the account and the place of the copy are free again.

The worker is told the bound and refuses a larger file before it sends a byte, so that the refusal
can name the size. It sends the size the file had when it was opened: what is appended to a log
meanwhile is not part of the download. When the agent ends a copy, the size it names is what it has
received until then.

A refusal is `host.error.no_space`, its detail the sizes in the words of `keel_types::copy::TooLarge`.
The file manager reads the two numbers back and answers
`hosting.file.error.too_large` with `path`, `size` and `limit`, both in whole mebibytes.

The file manager removes a staged file when the operation on it has ended, well or not. A caller that
left, or a panel that stopped, cannot, so `hosting-users` looks through the directory when it starts
and every minute after that. It removes a `keel-panel-download-<id>` last written more than 5 minutes
ago, since a download is opened as soon as the agent has answered and only then sent, and a
`keel-panel-upload-<id>` or `keel-panel-page-<id>` older than 48 hours, longer than the 25 hours an
operation on it is waited for. It touches no other name: a part the agent still writes is called
`.keel-panel-download-<id>.tmp`, and a copy of a site has the name of an archive.

### Jobs

Work that takes longer than an answer, such as the copy of a disk or the move of a machine, runs as
a transient service of systemd, which outlives the call, the kernel and the agent. An operation of a
product starts it and later asks for it by the id it chose:

```rust
let limits = JobLimits::new(512 * MIB, Duration::from_secs(6 * 3600)).cpu_percent(200);
let copy = AgentJob::new(format!("copy-{}", args.id), "/bin/sh", limits)
    .args(["-c", "exec /usr/bin/dd bs=4M conv=fsync <&3 >&4"])
    .file("source", &source, JobFileMode::ReadOnly)
    .file("target", &target, JobFileMode::ReadWrite);
scope.jobs().start(&copy)
```

`AgentScope::account(name)` tells a handler the uid and the home of an account of the product from
`passwd` and refuses whatever a job of an account would be refused for, except that the account is
closed: the list of a suspended account is written as well. `AgentScope::has_account(name)` tells only
whether the name is one the product may use and its uid lies in the range.

`AgentScope::jobs()` has `start`, `state`, `log`, `cancel` and `forget`. There is no operation of
the catalogue behind them: the kernel reaches a job only through an operation of a product, which
decides what may run, and a product sees its own jobs only.

| Of a job | What it says |
|----------|--------------|
| `id` | 1 to 64 lowercase letters, digits and `-`, no `-` at either end; the unit is `keel-job-<product>-<id>.service` |
| program, `args`, `env` | an absolute path, no shell in between, or a program of the product inside `keel` itself, `AgentJob::tool` ([13-cluster.md](13-cluster.md#agenttool-a-program-of-the-product)); at most 32 KiB each and 128 KiB together. Variables that steer a program of root, such as `LD_*`, are refused. They are visible to every user of the host (`systemctl show`, the unit file), so a secret never goes there |
| `limits` | memory and run time are mandatory, the run time at most 7 days; processor, number of tasks (at least 16, and one more for every file) and size of a written file are optional |
| `user` | `Temporary`, the default: a user that exists while the job runs, without capabilities and devices; `Root { writable }`, which may write under the at most 64 paths it names; or `Account { name }`, an account of the product, see "A job of an account" |
| `network` | `None`, the default; `Only(addresses)`, at most 64, none of them loopback, unspecified, multicast or IPv4-mapped; or `Full`. An address the host itself holds on an interface is not refused, and a job given one reaches the services of the host that listen there |
| `credential` | a name and at most 64 KiB, read by the program from `$CREDENTIALS_DIRECTORY` |
| `folder` | at most one directory where a job of a temporary user writes files that stay, such as the target of a backup. It belongs to root and to a group other than that of root, is not writable by everybody, and no part of its path is a link, `.` or `..`. The job is a member of that group while it runs and may do whatever the group may, so the product names a folder whose group was made for it and opens nothing else on the host. The agent does not check that: it takes any group but that of root. The group needs a name on the host, since systemd does not start a service in a group known by its number alone. What the job makes is open to the group (`UMask=0007`) and belongs to it when the folder carries the setgid bit; without the bit the next job, which is another user, cannot read it. There is no such folder below `/home`, `/root`, `/tmp` and `/var/tmp`, which are hidden from a job or its own. A job of root has its writable paths instead and is refused with a folder |
| `hosts` | names of hosts with the address each leads to, at most 16 names and 64 pairs, for a job with a list of addresses: the servers of names are not on the list, so a name leads nowhere without this. A name is one of the DNS, `localhost` excepted, and an address is one from the list. The names become the `/etc/hosts` of the job, with `localhost` in front; the host's own is not changed and not read. A name that is not there may still be answered by the resolver of the host where the host asks one through its socket, as with `nss-resolve`; what the job reaches is limited by the list either way |
| `journal` | a journal of its own for the output, a namespace of journald: `keel-` and at most 24 lowercase letters, digits and `-`. `log` reads it there, and it is not in the journal of the host. A job of an account may write 20 000 lines in 30 seconds into it, every other job 1000; journald raises the number with the space the journal has left and drops what comes above it. How much of it is kept is up to the `journald@<name>.conf` of whoever names it. Debian 13 writes such a journal out when the last job in it ends and refuses a start meanwhile, so the agent tries again for five seconds and then answers `host.error.busy` |
| `file` | at most 32; a regular file or a block device opened for the job, from descriptor 3 in the order given, so that a temporary user works on a disk it could not open. The program works on the descriptor itself: opening `/proc/self/fd/3` checks the rights on the file again, so for a temporary user it fails on a file of root with mode 0600 and works where the mode gives the access to everyone. The directories on the way to the file are not checked then, so a file with such a mode is kept in a directory of root with mode 0700. The agent opens the file in its own view of the host, where `/home` and `/root` are hidden and `/tmp` is its own, and follows no link in any part of the path. It needs systemd 253; Debian 12 has 252 and refuses the start |
| `socket` | a listening socket the job is connected to, counted and numbered among the files; whose it may be is in [13-cluster.md](13-cluster.md#agenttool-a-program-of-the-product). It lies in one of the directories `tools.job_sockets` of the policy names, `/run/keel-link` alone by default; any other is refused with `host.error.args` |

For a temporary user and for root the file system is read-only but for the paths named, `/home` is
hidden, `/tmp` and `/var/tmp` are the job's own and go with it, and privileges cannot be gained.
Where the host keeps `/tmp` in memory, as Debian 13 does, what a job writes there counts as its
memory until its end is recorded; one that fills its limit with it leaves the last step no room and
reads as `lost`, so large files go to `/var/tmp`, or to a writable path when they are to stay. For a
job of root this limits accidents and is no boundary: root finds ways around it, so what comes from
a customer is worked on by a temporary user, and the writable paths of a job of root lie where only
root writes. A list of addresses needs BPF, and systemd says nothing where the kernel does not give
it: the service would run with the whole network. So a job with a list first tries an address
outside of it, and where that goes through the start is refused with `host.error.unavailable`.

#### A job of an account

`JobUser::Account { name }` runs a program as a hosting account, the way its own processes run. The
caller gives the name alone; the agent takes the uid, the group and the home from `passwd` at the
start and refuses unless it knows all of this:

- the name is one the product may use, as for `host.user.*`, and the uid and the primary group lie
  in the `uid_range`;
- the account is not closed: the day it expires is not set or is still to come. Its password lock
  says nothing, since an account of the agent never had a password. A suspension and
  `host.user.delete` both set that day to one long past;
- the home lies directly in a home root of the product, is no link and belongs to the account.

The job is the account with the groups `/etc/group` gives it, as in its sites, starts in the home
and has `HOME`, `USER`, `LOGNAME`, `SHELL=/bin/sh`, `PATH=/usr/local/bin:/usr/bin:/bin` and
`LANG=C.UTF-8`; `env` adds to them and names none of them. The shell of the account is not asked, so
one with `nologin` runs jobs. The job sees the file system as the account does and no process of
another user, has no capability and no swap, half the usual weight of processor and disk, and lies in
the slice `keel-<product>-<uid>.slice`, where a product limits an account as a whole. The number of
its tasks is mandatory. Its end takes every process it left behind, in the background too. It cannot
report a `status`: what a customer runs would extend its own run time by the same way.

Privileges can be gained through a file that gives them, unlike in the other jobs: `sendmail` hands a
letter to the queue through a program with the group of Postfix. Every property that forbids it to a
service without root, a narrower network among them, is absent, so the `network` is `Full` and nothing
else. `file`, `socket`, `folder` and `hosts` are refused, since the agent would open them as root, and
so is a tool of the product: other processes of the account could steer it and speak for it. A
`credential` is read by the account, by its other processes as well while the job runs.

A start holds the lock of the accounts from the first look at the account until systemd answered, not
while the job runs. It never waits for that lock: during a deletion, while one waits, and in an
operation that began before the end of one, it is refused with `host.error.busy`, and a later call
finds out what became of the account. So an operation that holds the lock itself is refused or goes
on, but never waits for itself, and a deletion finds the processes of every job started before it. An
operation that read of an account after it began never starts a job as the next one with that name or
uid. What was decided before is not covered: an operation that waited for a deletion begins after it
with a fresh look, and a name its caller chose earlier is by then whoever has it.

A start that did not end well is stopped under the same lock, and one systemd gets to later finds its
directory of credentials gone and does not run. When the service was there, has ended or could not
be asked for, the start answers its error and the record stays, so the same `start` answers what
became of the job and never runs the program twice. A suspension does not take the lock: who
suspends an account cancels its jobs afterwards.

#### Secrets and records

A secret is written to `/run/keel-agent/credentials`, readable by root, for the time of the start
and deleted whatever became of it; the agent empties the directory when it starts. It is in no
argument, error or journal line. The arguments of a job are not journaled by the agent, though
systemd may log them.

The record of a job is `/var/lib/keel-agent/jobs/<product>/<id>`, root's alone:

- `job.json`, the time of the start, the journal of the job when it has its own, and a digest of
  what was asked, without the values of the credentials. A second `start` with the same job answers
  the state of the first, which makes it safe to repeat after a lost answer as long as the record is
  kept; another job under the same id is `host.error.exists`;
- `hosts`, the `/etc/hosts` of a job that names hosts, mode 0644;
- `cancelled`, the mark of `cancel`;
- `ended` and `report`, written by root as the last step of the service: how it ended, and the last
  status text. The step is not part of the service itself but of a drop-in for all `keel-job-*`
  services, `/run/systemd/system/keel-job-.service.d/end.conf`, which the agent writes before the
  first job after a boot: systemd 252 forgets such a step of a transient service at a
  `daemon-reload`, and an update of Keel does one while jobs run.

| `phase` | When |
|---------|------|
| `running` | the unit is there and has not recorded its end |
| `succeeded` | the program ended with 0 |
| `failed` | with a `reason`: `exit <code>`, `signal <name>`, `memory`, `run_time`, or the word of systemd |
| `cancelled` | it was cancelled before it ended, whatever it ended with |
| `lost` | neither the unit nor its end is there: the host lost power, or the last step could not run |

`status` is the last text the main process of the job sent with `sd_notify` (`STATUS=copying 40%`),
the way to report progress. `log` answers the last lines of the journal of the unit, at most 200 of
them and 64 KiB. A normal reboot ends a job the way a stop does: `failed` with a signal, or
`succeeded` for a program that catches SIGTERM and exits with 0, so a program that stops early exits
with another code.
Nothing starts a job again by itself, since only the product knows whether its work may be repeated.

`start` that did not hear from systemd in time answers `host.error.timeout`, one whose `systemd-run`
was killed `host.error.exec_failed`; both keep the record, so a later `state` tells what became of
the job and the same `start` never runs it twice. A product has at most 64 unfinished jobs,
`host.error.busy` beyond. `forget` removes the record of a job that ended; one nobody forgets goes
after 7 days, a lost one 14 days after its start. The operations on one job exclude each other, but
for `log`, which only reads; they take no lock of "Locks and the answer limit" by themselves, that
is up to the operation that calls them, but for the start of a job of an account.

A task of the kernel drives a job: it starts it under an id derived from its own, keeps the id in
its checkpoint, asks for the state every few seconds and reports the status text as its progress.
Stopped by the button it cancels the job; stopped by a drain it leaves it running and finds it again
after the restart ([05-modules.md](05-modules.md)).

**The key of the agent.** An operation sometimes has to know later what the agent itself said
earlier, while everything in between was in the hands of `keel`. For that `AgentScope` has
`authenticate(purpose, bytes)`, which answers a tag of 32 bytes, and
`is_authentic(purpose, bytes, tag)`. The tag is HMAC-SHA-256 under a key only the agent has, over the
product of the request, the policy class of the operation, the purpose and the bytes, each with its
length before it, so a tag made for one product, class or purpose holds for no other. A scope
without a key answers `host.error.unsupported`.

The key is `archive.key` in `/var/lib/keel-agent` (the tool `agent_dir`): 32 random bytes in a file
of `root` with mode `0600`, in a directory of `root` with mode `0700`, outside `/var/lib/keel`, which
belongs to `keel`. The directory also holds the records of the jobs and, on a node, the last contact
with the panel; whichever is written first makes it with that mode, and nothing that deletes a record
touches the key. The first `authenticate` makes the key: it writes it beside its place, syncs it,
renames it and syncs the directory, under a lock on the directory, so two first requests get one key.
A key that is a link, belongs to another uid, has another mode or another length is refused with
`host.error.policy` and stays as it is, since a new key in its place would quietly disown every tag
given before. `is_authentic` never makes a key: without one no tag is authentic. The key goes into no
answer, journal line or error, `keel backup` does not hold it, and what the agent signed on one server
means nothing on another.

The key, the jobs and the contact hold their directory to one rule. When it belongs to `root` and lets
others look into it, the agent closes it to them, says so in its log and goes on, since they could
see names there and nothing else. When it belongs to somebody else or lets others write to it, it is
refused and stays as it is, since what lies there may not be the agent's own. So `agent_dir` names a
directory for the agent alone, never one that other programs use.

### Duties

A product that looks after something on the host by the clock contributes an `AgentDuty`, which the
agent calls without a caller; how it is written and what it may do is in
[13-cluster.md](13-cluster.md#agentduty-work-by-the-clock). The duties of all products share one thread
and wait for each other, which is right for nearly all of them: no two run at once, and a server does
not get a thread for everything that is looked at twice an hour.

`.apart()` gives a duty a thread of its own, `keel-duty-<name>`. It is for a duty that undoes something
others are waiting for, where a minute late is a fault of its own: lifting the pause of a machine whose
job has died, or cancelling a copy that nobody wants any more. The common thread may be busy for
minutes, raising machines after a reboot for one. It is not for a duty that is merely frequent, nor for
one that takes long: that one moves its work into a job and stays on the common thread. A duty kept
apart runs beside the others, so it relies on the locks of the operations it calls and shares no state
with another duty of its product without a lock of its own. It is called no more precisely than any
other, and it waits like any other for the object an operation holds. A thread that breaks takes only
its own duties with it. When the host gives no thread for a duty kept apart, the agent says so in its
journal and calls the duty on the common thread, where it may wait for others, until the agent starts
again.

### Leaving accounts

A product that keeps something of an account outside its home, such as its SSH keys or its schedule,
contributes an `AgentLeaving` that removes it:

```rust
r.contribute(
    AgentLeaving::new("panel", |scope, account| keys::remove(scope.policy(), account))
        .policy("access")
        .without_section(|account| keys::remove_default(account)),
);
```

A name and a uid are given again, the lowest free uid first, so a file left under the name `alice`
would open the home of the next `alice` to the owner of the last one. The agent therefore calls the
contribution itself, and `AgentAccount` tells it whose things to remove:

| When | `name` | `uid` | `home` |
|------|--------|-------|--------|
| `host.user.delete`, once the account is locked and its crontab is gone, before its processes are ended and `userdel` runs | yes | as in `passwd` | as in `passwd` |
| the repeat of a deletion that ended halfway, the account being there | yes | as in `passwd` | as in `passwd` |
| `host.user.delete` for a name that is not in `passwd`, as after a `userdel` by hand; the answer stays `removed: false` | yes | none | none |
| `host.user.create` of a new account, before it makes a directory, a group or an account | yes | the one the account is about to get | none |

The name has passed the rules of "Account names and homes". Nothing is called for an account that
`host.user.create` finds there, since that would take the keys of a living user. When an account was
removed by hand, what is kept by its name goes with the next deletion or creation of the name, and
what is kept by its uid when a new account is about to get the uid. The crontab of a name without an
account is removed at the same two moments.

A failure ends a deletion before `userdel`: the account stays, locked, and the repeat calls the
contributions again. It ends a creation before anything is made. So a contribution finds nothing to
remove without failing and may be called any number of times.

What is called is every contribution of the product that sends the operation, whose account it is, one
after the other in the order the modules contributed them. One that fails does not keep the next from
its call, and the refusal, `host.error.exec_failed`, names each that failed by its class.

`caller()` is `Agent`, and there is nothing to call an operation with. `jobs()` reaches the jobs of the
product, so a contribution can cancel those of the account and remove their records; a job that would
start as an account is refused with `host.error.busy`. The lock of the host is held meanwhile, in a deletion that
of the accounts too, so a contribution that could wait for either would wait for itself. For the same
reason an operation that writes what a contribution removes asks for the lock of the host,
`AgentAccess::Host`, and looks the account up under it. Under the lock of an object it would run
beside the deletion, and what it writes could land after the contribution was done and wait for the
next owner of the name.

`scope.policy()` is the class named like the product, or the one of `.policy(class)`. Root may have
taken that class out of `agent.yaml` while the files made under it are still there:
`without_section` is called then, without a scope. It stands here for a class that is not granted,
while `without_section` of an [AgentHold](13-cluster.md#agenthold-why-a-node-is-busy) stands for a
product without a section; such a product has no account operations at all. A contribution without it
fails when its class is not granted, and the accounts of the product are neither deleted nor made
until root adds the class. An installation whose `agent.yaml` is older than the class is in that
state from its update on, so a contribution with a class of its own brings `without_section`.

Each contribution has 15 seconds, on a thread of its own. The agent cannot stop a thread, so one that
is late fails and works on, and until it ends:

- deleting the account, unlocking it with `host.user.modify` and making a new one of that name answer
  `host.error.busy`, and no other new account gets the uid. Whatever the thread still removes belongs
  to the account it was called for;
- the contribution is not called for another account and fails at once for each, so the product
  neither deletes nor makes accounts while it hangs. The thread ends with the agent, so after a
  restart the deletion can be repeated and calls the contributions anew.

A contribution leaves nothing working when it returns, since the agent would not know of it. A panic
is a failure like any other. What it panicked with may hold a command or a password, so neither the
answer nor the journal has it, only that the contribution of that class panicked.

## Policy: agent.yaml

The policy lives at `/etc/keel/agent.yaml` and is read by the privileged process. It is one file
for the installation: the shared keys at the top, then a section per product for what stays per
product. The release ships the sections of its products but that of `containers`, which
`keel containers setup` writes, run by root or by a job of the agent that installs the program
`containers` (see "Installing containers"). `keel product enable` never edits `/etc/keel`; the operator
edits one file.

```yaml
policy:
  uid_range: { from: 100000, to: 165535 }
  file_roots: { zones: /etc/bind/zones, named: /etc/bind/keel, vhosts: /etc/nginx/conf.d, www: /var/www, pools-8.2: /etc/php/8.2/fpm/pool.d, pools-8.3: /etc/php/8.3/fpm/pool.d, pools-8.4: /etc/php/8.4/fpm/pool.d, mail: /etc/postfix/keel, dovecot: /etc/dovecot/keel, maildirs: /var/lib/keel-panel-mail, certs: /etc/ssl/keel, acme: /var/lib/keel-panel-acme, dumps: /var/lib/keel-panel-dumps, ftp: /etc/vsftpd/keel, ftp-users: /etc/vsftpd/keel-users, transfer: /var/lib/keel-panel-transfer, backups: /var/lib/keel-panel-backups }
  services: [named, nginx, php*-fpm, postfix, dovecot, mariadb, vsftpd]
  checks: { nginx.test: ["nginx", "-t"], named.check: ["named-checkconf", "-z"], php8.2-fpm.test: ["php-fpm8.2", "-t"], php8.3-fpm.test: ["php-fpm8.3", "-t"], php8.4-fpm.test: ["php-fpm8.4", "-t"], postfix.check: ["postfix", "check"], dovecot.check: ["doveconf", "-n"], vsftpd.check: ["vsftpd", "/etc/vsftpd.conf", "-v"] }
  exec_allow: [certbot, quotatool, { mariadb: [mariadb, --batch, --sandbox, --skip-column-names] }, { mariadb-dump: [mariadb-dump, --single-transaction, --quick, --routines, --triggers, --events] }, { postmap: [postmap, "hash:/etc/postfix/keel/keel-panel-domains", "hash:/etc/postfix/keel/keel-panel-mailboxes", "hash:/etc/postfix/keel/keel-panel-aliases"] }, { mail.archive: [tar, --create, --file=-, --directory=/var/lib/keel-panel-mail, .] }]
  plugins: { root: /var/lib/keel/plugins, user_prefix: kp_ }
  products:
    bill: { drop_in_prefix: keel-bill- }
    dns: { drop_in_prefix: keel-dns- }
    panel: { user_prefix: hp_, names: bare, home_roots: [www], home_group: www-data, account_roots: [ftp-users], classes: { mail_signing: {}, backup: { archives: backups, homes: www, maildirs: maildirs, dumps: dumps }, schedule: { memory_mb: 512, tasks: 64, run_minutes: 360, account_memory_mb: 1024, account_tasks: 100 } }, drop_in_prefix: keel-panel- }
    vm: { classes: { vm: { storages: {}, bridges: {} } }, drop_in_prefix: keel-vm- }
  timeouts: { default_seconds: 120, tools: { apt_get: 1800, certbot: 600, keel: 600, mariadb: 3600, mariadb-dump: 3600, mail.archive: 3600 } }
  packages: { allow: [curl, ca-certificates, openssl, zstd, postgresql, nginx, php-fpm, php-curl, php-gd, php-intl, php-mbstring, php-mysql, php-xml, php-zip, mariadb-server, mariadb-client, postfix, dovecot-core, dovecot-imapd, dovecot-lmtpd, vsftpd, libpam-pwdfile, bind9, bind9-utils, bind9-dnsutils, rspamd] }
  software: { allow: [nginx, php, vsftpd, mariadb, postgresql, bind, postfix, dovecot, containers], deny: [] }
```

This is `deploy/agent.yaml` as the release ships it; the installer writes the range it allotted
over `uid_range`. An `agent.yaml` of an earlier release does not have the class `mail_signing` of
`panel`: `keel panel setup mail` adds it, run by root or by the job that installs `mail`, keeps every other
byte of the file and leaves the file as it was in `/etc/keel/agent.yaml.before-mail`. Nor does it have
`schedule`; the agent then refuses the operations of
[the tasks by the clock](#the-tasks-by-the-clock) and does everything else as before. No release ships the
class `access` of `panel` either, `{ shell: allow | refuse }`: `keel panel setup ssh` adds it with `allow` and
leaves the file as it was in `agent.yaml.before-ssh`. With `refuse` that command leaves no account of the
sites a shell. An `agent.yaml` without the class works as before.

| Key | Meaning |
|-----|---------|
| `uid_range` | `{ from, to }`, the uids and gids the agent may create and impersonate; a range reaching 4294967295, the id that means "unchanged" to `setresuid` and `fchown`, is refused |
| `file_roots` | named directories the file and template operations may write to; `dest.root` in a request refers to a key of this map |
| `services` | units the service operations may act on, an entry carrying at most one `*` for a version |
| `checks` | named validation commands with a fixed argument vector; `validate` in a request refers to a check by name |
| `exec_allow` | entries `host.exec` and cron jobs may run: a binary name, or `name: [binary, arguments…]`; a name appearing twice fails the policy |
| `tools` | the paths of the tools the agent runs, each with a default: `systemctl`, `getent`, `useradd`, `userdel`, `groupadd`, `groupdel`, `usermod`, the `shells` file, `apt_get`, `dpkg_query`, `apt_cache`, `setquota`, `repquota`, `cron_dir`, `cron_spool`, the directory of the per-user crontabs `host.user.delete` and the server for clients clear, `/var/spool/cron/crontabs` by default, `kill`, which `host.plugin.stop` runs under a plugin's account to end every process of it, `dpkg`, `systemd_run`, `software_dir`, the directory of the software jobs, `/var/lib/keel-software` by default, `agent_dir`, the directory of the key of the agent, `/var/lib/keel-agent` by default and always absolute, `keel`, the binary `host.home.*` re-executes, `/proc/self/exe` by default, `runuser`, `pg_createcluster`, `pg_lsclusters` and `systemd_tmpfiles` for the server for clients, `system_root`, the directory its configuration and data are under, `/` by default and always absolute, `setpriv`, `postgresql_bin`, the directory of `psql`, `pg_dump` and `pg_restore`, `/usr/lib/postgresql/17/bin` by default, and `postgresql_socket`, the directory of the socket and the PID file of that server, `/run/keel-panel-pg` by default and always absolute, which its creation and its dumps share, and for "Jobs" `journalctl` and the directories `jobs`, `credentials` and `units`, `/var/lib/keel-agent/jobs`, `/run/keel-agent/credentials` and `/run/systemd/system` by default; the tests point them at stubs. `job_sockets` is a list instead of a path: the directories a socket of a job may lie in, `[/run/keel-link]` by default and none when the list is empty. Only the very directory counts, not one below it or one whose name begins alike, and an entry that is not an absolute path without `.` and `..` fails the policy. Whatever listens in a directory of this list is spoken to by root, so `/run`, `/run/keel` or the directory of a container engine does not belong there |
| `products` | a section per product id: `user_prefix`, the prefix of the operating-system user names the agent creates and manages for that product; `drop_in_prefix`, the prefix of that product's own files in include directories; `account_roots`, the file roots whose file names are account names under `user_prefix` instead of names under `drop_in_prefix` (the per-login files of vsftpd), each of them a file root of a product with a `user_prefix`; `classes`, the policy classes of its `AgentOp` contributions; `names`, `strict` when the key is missing or `bare`, which only one product may name and only with a `uid_range` (see "Account names and homes"); `home_roots`, the file roots that hold the homes of its accounts, each a file root that is not one of its `account_roots`, admitted only with `names: bare`; `home_group`, the group the web server runs in, which gets search on every home the agent makes in a home root, admitted only with `home_roots`. The agent applies the section named by the `product` field of the request and refuses a request whose product has no section; `host.system.info`, `host.node.facts`, `host.panel.seen` and `host.software.*` need none, and the `host.plugin.*` operations take the `plugins` section in its place, under the product `plugin`, which has no section. |
| `timeouts` | `{ default_seconds, tools, answer_seconds }`: `answer_seconds` is the answer limit of "Locks and the answer limit", 1 to 86400; the others are the seconds every process an operation runs may take, `default_seconds` for all but the tools named in `tools`, 120 when the section is missing. A tool is named as the policy names it: a check, an entry of `exec_allow`, or one of the tools the agent runs (`systemctl`, `getent`, `useradd`, `userdel`, `groupadd`, `groupdel`, `usermod`, `apt_get`, `dpkg_query`, `apt_cache`, `setquota`, `repquota`, `kill`, `keel`, `systemd_run`, `journalctl`, `runuser`, `pg_createcluster`, `pg_lsclusters`, `systemd_tmpfiles`; `dpkg` runs under the limit of `apt_get`); a name the policy does not know, zero and more than 86400 fail the policy. When the time passes the process and its process group are killed, the lock is released, and the operation answers `host.error.timeout`, which its journal line carries as the outcome. A tool whose stdout and stderr together exceed 16 MiB, the frame limit of the client, is killed and answers `host.error.io`; a tool that exits while a descendant still holds its pipes returns what it wrote after a grace of 2 seconds, the agent logs a warning, and the descendant is left running |
| `downloads` | `{ file_mb }`: the mebibytes of the largest file `host.home.read` copies, 1 to 1048576 and 10240 without the key or the section; see "The size of a download". A release does not ship the section, since an agent of an earlier one refuses a policy that has it |
| `reserved` | user and group names a new account under `names: bare` may not take, on top of the list the agent carries (see "Account names and homes"); each a valid user or group name |
| `packages` | `{ allow }`: the package names `host.pkg.install`, `remove` and `get` accept, each a valid package name; a request naming another package is refused with `host.error.policy` before any tool runs, and without the section no package is allowed |
| `software` | `{ allow, deny }`, one of them at least: ids of the catalogue, a program with all its modules; an id the catalogue does not carry fails the policy. An update does not edit this file, so a list a release shipped says what the catalogue was then and not what root decided. In a file without the key `deny`, `allow` that equals, as a set, the list of the eight programs before `containers` is the untouched list of an earlier release and allows the whole catalogue. In a file with `deny`, even an empty one, as releases ship it since, the list of those eight and `containers`, the shipped one, allows the whole catalogue too, `guard` and `ssh` with it. Any other list allows what it names and nothing else, so taking a name out forbids that program. Without `allow` the whole catalogue is allowed when `packages.allow` equals one of the lists a release shipped, and otherwise only the programs and modules whose packages it names. `deny` is stronger than all of that: `deny: [containers]` refuses the program whatever `allow` and `packages` say, and it is the way to forbid a program in a file of an earlier release. An earlier release does not load a policy with `deny`, nor one whose `allow` names `containers`, so before going back to one take `deny` and that name out |
| `plugins` | `{ root, user_prefix }`: `root`, the directory holding one directory per plugin, `/var/lib/keel/plugins` as shipped; `user_prefix`, the prefix of the plugin accounts, `kp_` as shipped, refused when it is a prefix of the `user_prefix` of a product or that one of it, so a plugin account is never a product's account; a plugin id longer than 29 characters gives no account name and its start fails; without the section every `host.plugin.*` operation answers `host.error.policy` |

The placement rules hold for every file the agent writes. The root of `file_roots` is
canonicalised; a symbolic link at the target is refused, and no path is followed or changed
after it is opened: a temporary is created with `O_EXCL` and `O_NOFOLLOW` beside the target, its
owner and mode applied to the open handle before the rename, and the previous content, mode and
owner are read from one no-follow handle. A mode is octal up to `1777` for a file and `3777` for
a directory; nothing carries the setuid bit, a file carries no setgid bit and never the
other-write bit, and a directory carries the other-write bit only with the sticky bit. A file the
agent reads for `host.fs.read`, `host.fs.write` or `host.template.apply` is read up to 8 MiB and
refused beyond. Every tool runs with a cleared environment, a fixed `PATH` and a process group of its
own, which a timeout kills whole, and account lookups go through `getent` as a process, so the static
build is not tied to the C library's name service. A service name starting with `-` never reaches
`systemctl`. What waits for what is in "Locks and the answer limit".

An agent killed in the middle of a dump or a download leaves the temporary, as large as the database
or the file, which no operation lists or removes. So a starting agent looks through the roots `dumps`
and `transfer`, once it holds its
socket and before it takes a request, when no agent writes there. It removes the regular files named
`.<name>.tmp` with `<name>` under the `drop_in_prefix` of a product, of its own uid or the kernel's
and of the mode `0600` it makes them with, follows no link, names each in its journal and touches no
other root. What it cannot remove it reports and starts all the same.

Everything outside the policy is refused. The agent does not hold a copy of the kernel's principal
or account model: the policy is about the host, and who may call a function is decided by the
kernel's guards before the request reaches the agent ([03-access.md](03-access.md)).

### Account names and homes

Without the key `names` a section is strict: an account of the product is a name under its
`user_prefix`, and every account operation checks the prefix and the uid against `uid_range`. The
installer keeps an `agent.yaml` it finds, so an installation that predates the key stays strict
after an update, and a broader root policy needs a line written by the administrator and a restart
of the privileged unit. The release ships `names: bare`, `home_roots: [www]` and
`home_group: www-data` for `panel`, with
`user_prefix: hp_` kept as the prefix of the names made before, which the MariaDB journal takes in
once (see "MariaDB names and the journal").

Under `names: bare` an account name is what the customer typed: a lowercase letter followed by at
most 31 lowercase letters, digits, `_` or `-`, and the section needs a `uid_range` that starts at
1000 or above and leaves out 65534 and 65535, the ids of `nobody` and of the error value, so that no
system account and no overflow id is ever taken for an account. Two lists keep names away from the
customer. A name that starts with `keel` or `kp_`, with the `user_prefix` of `plugins` or with the
`user_prefix` of another product belongs to Keel, a plugin or that product, and every account
operation refuses it, whatever its uid. The second list holds the names of the system: the base
accounts and groups of Debian such as `root`, `adm`, `sudo` and `nogroup`, the accounts of the
packages `packages.allow` may install (`www-data`, `postfix`, `postdrop`, `dovecot`, `dovenull`,
`mysql`, `bind`, `ftp`, `postgres`, `ssl-cert`, `_rspamd`) and of the packages a host commonly carries besides
(`nginx`, `apache`, `caddy`, `haproxy`, `redis`, `memcached`, `unbound`, `docker`, `plocate`),
`debian`, `ubuntu`, `html`, `anonymous`, the mail roles `postmaster`, `hostmaster`, `webmaster` and
`abuse`, the names under `systemd-`, `debian-` and `_`, and the names the top-level key
`reserved: [..]` of the policy adds. Only `host.user.create`, when it is about to make an account, and
`host.user.check` consult it: an account that is already in the range keeps being changed, locked
and deleted when its name lands on the list later. A test of the agent holds a table of the
accounts each package of the shipped `packages.allow` installs, and a package without a row there
fails it. Every operation on an existing account — `host.user.create` answering an account that is
there, `modify`, `delete`, `get`, `host.home.*`, the uid a cron job runs as, `host.quota.set` —
accepts it only when both its uid and its primary gid lie inside `uid_range`; a name of
`/etc/passwd` outside the range answers `host.error.policy`. The lists of users, groups and quotas
show the accounts that pass these rules. The file names of an account root are checked by the same
rules, without the prefix, and a name of the second list only when it is an account of the range.
`agent-exec` already admits a uid by the range and the primary group of its account alone, so it is
the same in both modes, and plugin accounts stay under the prefix of `plugins`.

A home root holds the homes of the accounts, one directory per account named after it. A
`host.user.create` whose `home` names a home root must name the directory after the account. The
agent opens the root with `O_DIRECTORY` and `O_NOFOLLOW` and refuses it unless it belongs to the
agent's uid and nobody else may write to it, creates the directory with `mkdirat` on that
descriptor, which fails on anything already there — a directory such as `html`, a file, a link or a
dangling link — so an existing entry is refused and never changes owner, opens it with
`O_DIRECTORY` and `O_NOFOLLOW`, checks that it is the agent's own, settles its owner and mode on that
descriptor, and only then runs `useradd --no-create-home --home-dir`. A new home is made without
`/etc/skel`, so it starts empty; the homes `useradd --create-home` made before keep their `0700`
and their files, since the agent never changes a home it did not make. Without `home_group` the home gets the account's uid and gid with `fchown` and mode
`0700` with `fchmod`, what `useradd --create-home` gave a home before from `HOME_MODE` of Debian's
`login.defs`, which no worker of nginx can enter. With `home_group` it gets the account's uid and
that group with `fchown`, then mode `0710` with `fchmod`: the account owns it, the web server, whose
workers run as `www-data`, may pass through it to the document roots below, and nobody else may
enter it. The directory is `0700` from `mkdirat` until both calls have run, so it is never open
wider than the end state. `0711` would let every other account with a shell or with PHP reach the
files of the home that carry the usual `0644`, and `0750` would let the web server list the home.
The account's own group stays its primary group; `useradd` adds no supplementary group, and the
agent refuses a new account, before it makes a directory, a group or an account, when the home
group is not a group of the host, when its gid lies in `uid_range`, where it would be a customer's
group, or when it already lists the account as a member, since a member of the home group enters
every home. The group is the root policy's and never part of a request; `host.user.check` and the
removal of a home look at the uid alone. A home belongs to its account, so a process of the account,
its shell, PHP or FTP, may change the mode of the home itself; `host.home.chmod` reaches only the
entries below the home, and a link inside the home that points at the home is refused by the worker
as leaving it. A crontab of that name and what the products keep of it are removed before that
directory is made (see "Leaving accounts"). When `groupadd`, the settlement or `useradd` fails, the
directory this call made is removed if the root still holds that same directory and it is empty, and
left otherwise with the reason in the detail; when the directory cannot be opened right after
`mkdirat`, it is removed by name, which is safe because nobody but the agent writes to the root. A process
that stops between the directory and `useradd` leaves an empty directory owned by an unused uid,
which a later create of that name refuses until the administrator removes it. A new account never
gets a uid that owns an entry directly in a home root or in the root its home is placed in, so a
home left behind by an earlier account, whether a bare home or a `keel-panel-<name>` one, is not
handed to a stranger with its files. A home in a root
that is not a home root follows the strict rules, a name under `drop_in_prefix` and
`useradd --create-home`.

`host.user.delete` first locks the account with `usermod --lock --expiredate 1` and removes its
crontab from `tools.cron_spool` (`/var/spool/cron/crontabs` by default), so nothing of it starts
between the end of its processes and `userdel`; a missing spool means no crontab, and an agent that
does not run as root and may not read the spool, as in a test run, logs a warning and skips it. Then
the products remove what they keep of the account (see "Leaving accounts"). A lock that fails refuses
the delete before anything else changes, and an account that a product could not let go of, or whose
`userdel` fails afterwards, stays locked until the delete is repeated. With `remove_home` it removes
the home under `names: bare` only when the home that `passwd` names lies directly in a home root and
is, read without following a link from the descriptor of that root, a directory the account's uid
owns; then `userdel --remove` runs, and
otherwise `userdel` alone, the answer carrying `home_removed`. The root belongs to the agent and
nobody else writes to it, so the entry checked is the one `userdel` removes. A home root that
another uid owns or that its group or others may write to does not stop the delete: the account is
removed, the home stays and the answer carries `home_removed: false`, and `host.user.check` answers
`free: false` for every home in such a root. `Users::remove` of `keel-host` hands `home_removed`
to the caller.

In a home root the file operations, the archives of `hosting-backup` and the per-file listing
accept, besides the names under the product's `drop_in_prefix`, the home of an account of the
product: a name that passes the account rules of an account whose uid and gid lie in the range and
whose home in `passwd` is that path. The homes `keel-panel-<name>` of earlier accounts stay
reachable in both modes, and every other root keeps its rules. `host.fs.remove` in a home root
refuses the home of any account of `passwd`, under either form of name, since only
`host.user.delete` removes a home. A restore by `hosting.backup.unpack` gives every file and
directory it makes the uid that owns the home and the primary group of that uid in `passwd`, never
the group of the home itself, which is the web server's under `home_group`, and leaves the owner and
the mode of the home as they are.

`host.policy.get` lets a product learn how its section names accounts before it sends a name, and
`host.user.check` lets a form refuse a name before the transaction that records it; both only read.

KeelPanel asks `host.policy.get` when `hosting` starts, every hour and at the first call that needs
the answer while it has none, and keeps the answer in memory only, so a switch of the policy needs
no restart of the kernel. It names bare only when the agent answers `names: bare` with a home root;
an agent that answers neither, that lacks the operation or that never answered leaves it strict,
with `hp_`, the homes `keel-panel-<name>` under `www` and the database names that carry their
hosting user, exactly as before. Under bare names a `before` hook of `hosting.user.create` asks
`host.user.check` and takes a name only when no account of that name is on the host, its home in
every home root is free and the panel holds no user of that name; an administrator sees which of
these stopped it, every other level sees the one answer that the name is taken, so a form never
tells a customer which accounts the host holds; an agent that fails to answer the check is named
to an administrator with its detail and is the plain `keel.error.unavailable` for everybody else.
The rows of hosting users, databases and database users carry `on_host`: `true` once the agent
made the thing, `false` after a definite refusal (`host.error.exists`, `host.error.policy`, or
`created: false` for a new user, in both modes) of the first attempt, `NULL` while no answer came
and in the rows made before the column; a retry of `hosting-db` that fails leaves it as it was. Only
a row in `active` or `suspended` is named in a grant, as the owner of a
database or login, to a site, an FTP login, a backup, a dump, a restore or the file manager, and a
row with `on_host = false` sends nothing to the agent when it is deleted, suspended or resumed,
alone or with its account; a row in `error` with `NULL` still sends the drop, since an unanswered
create may have made the thing and the journal of the agent decides what it removes. A database
server reached through `DbClient` has no such journal, so there a row in `error` with `NULL`
sends no drop ([05-modules.md](05-modules.md#the-panel-bundle)). A row still `pending` sends nothing when it is deleted unless its
create hook has already written `on_host`: the hook writes the answer only to a row that is still
there, and when it finds none and the agent made the thing, it removes it with the ordinary
deletion; the deletion locks its rows, so it either sees the answer or leaves the removal to the
hook. A database user stays `pending` with `on_host = true` while its hook sends its grants, and
its deletion then sends the drop. KeelPanel runs one process per installation, so a database or
database user still `pending` when `hosting-db` starts lost the hook that would have finished it
with the process before: the start of the module turns every such row into `error` with
`hosting.database.error.interrupted` and leaves `on_host` as it was, so its deletion sends the
drop, and then locks the database users among them whose account is not in service. A database user
still `pending` refuses a new password and a change of its databases with
`hosting.database.error.user_pending`, since its hook has read them already.
Its `error` holds a key of the panel or of the agent, never the agent's detail. `host.error.exists`
turns into the key that the name is taken. A refusal by policy keeps `host.error.policy` on a
strict host. Under bare names a database and a database user turn it into the key that the name is
taken, while a hosting user keeps it in the row: an administrator reads it as it is, since no free
id in `uid_range` is not a taken name, and a reseller and a user read it as taken. A refusal by
policy also asks `host.policy.get` once more, so a switched agent is followed at the next refusal
rather than within the hour.
Database names are shared by every client of the server and only the rows of the panel say whose
a name is, so `hosting-db` never sends a right by a name it read earlier. Right before each
`grant` and `revoke` the hook takes the row of the database by its id and then the row of the
database user `FOR SHARE` in a short transaction of its own, checks that both are still there,
of one account and usable, sends the statement and commits. A row that is gone is skipped: the
deletion of a database user drops it with its rights, and the agent revokes what the logins of
the journal hold on a database before it drops it under bare names. The deletions take these rows
`FOR UPDATE`, so a name is not freed while a right on it is on its way, and the transaction lasts
no longer than one call of the agent, which `timeout_seconds` of the host client bounds. A new
password goes the same way under the row of the database user alone, and so do `user.lock`
and `user.unlock` under its name and then its row: a suspension or a resumption hands the ids of its
rows to the hook, which sends `user.unlock` when the account is in service while it holds the row
and `user.lock` otherwise, so a lock that reaches the agent after a resumption leaves the login
open. That row is held `FOR NO KEY UPDATE`, since the answer also takes its mark `behind`.
On a strict host the agent revokes nothing when it drops a database, so a right a database user
got while it was still being made can outlive a database deleted at that moment until the database
user itself is deleted. A drop by name never removes what another row made under that name since:
the create hook holds a transaction-level advisory lock on the name, `hosting_database.database:`
or `hosting_database.user:` followed by the name, from its call to the agent until it writes
`on_host`, and the drop holds the same lock while it looks for a row of that name and sends the
statement. A row with `on_host = true`, or with `NULL` in `active` or `suspended`, the rows made
before the column, means the agent made the object for that row, so the drop is not sent and a
warning is logged; a row still `pending`, with `false` or with `NULL` in `error` does not stop it.
The undo of a create hook whose row was deleted runs after the hook has let its lock go. A hook
takes one name as the first lock of its transaction, then at most rows of that name, and never waits
for the lock of an account or for a second name. `hosting.database.adopt` takes several: the
lock of the account first, then the row of the server `FOR SHARE`, then the names of the databases
and after them the names of the logins, each group in ascending order, then `FOR SHARE` the rows of
the databases its logins own, and the row of a login under its name. `hosting.database.release` and
`hosting.database.user.release` take the names of their rows, server by server and in ascending
order, before the rows themselves and wait for no account. The order is that of the bytes, sorted by
the panel and never by the collation of its database. `hosting.database.server.forget` holds the row
of the server `FOR UPDATE`, then the names of the databases and after them of the logins on it, and
then the rows of databases before those of database users; no hook that holds a name waits for the
row of a server. No cycle closes: two adoptions meet their names in the same order, a hook that
holds a name the adoption waits for needs nothing the adoption holds, since the names are taken
before the rows they stand for, and whoever else takes the lock of an account, the forms, a
suspension, a resumption
and the end of a create hook, waits for no name while holding it. Every
path takes the rows of databases before the rows of database users, the databases in the order
of their names: the forms of a database user lock the databases they grant `FOR SHARE` before the
foreign keys of the new grant rows reach the database user, and the removal of an account locks
its databases before it deletes its database users. The create hook of a database user writes its
answer under the advisory lock of the account that the suspension and the resumption of the
module take as well, then reads the state of the account; when the account is not active it turns
the row `suspended` in the same transaction and sends `user.lock` after the commit, as a
suspension does, so a database user made while its account is suspended is never left open.
Hosting users follow the same rules. When `hosting` starts, every hosting user still `pending`
moves to `error` with `hosting.user.error.interrupted` and `on_host` left `NULL`, and waits for
"Retry". A hosting user whose create hook could not read or write the database stays `pending` and
is taken up again without a person. A loop of `hosting` reads the rows `pending` for over a minute
once a minute, looks every second in memory for those a hook left behind, skips a row whose attempt
is under way, since every attempt holds the turn of its row in the memory of the panel, and tries
the others; after a failed retry it waits 2, 4, 8 and 16 minutes. After five failed retries the row
moves to `error` with `hosting.user.error.unfinished`. Its `on_host` is then `true` when the agent
made its account, `NULL` when a call was left without a definite answer, and `false` when the agent
refused the name, named another account under it or was never asked, so the deletion of the row sends
nothing for an account that is not its own. Until the row is settled the panel keeps in memory what
the agent answered. An account the agent answered with `created: true` for this very row belongs to
the row: a retry asks the agent again and takes `created: false` as success only when the name, the
uid, the gid and the home are those of that answer; any other account of that name is refused as
taken, as on a first attempt, and ends that memory. A refusal by policy does not say whose the
account is, so it keeps the memory and the row goes to `error` with `on_host = true`. A call that failed without a definite refusal is
not sent again by the loop, its error is written to the row; "Retry" sends it anew. The memory of an
account the agent made outlives the move to `error`, so "Retry" can still finish the row. When the
row is deleted, the account made for it is removed once the agent names the same uid, gid and home,
and any other account is left alone; a removal that fails is repeated with the same pauses and the
same limit, and the log then names the account and its uid. A restart loses this memory, so the rows
it finds `pending` go to `error` as said above. When the panel remembers no such answer and the row
has no mark `confirmed`, which its creation or the comparison after a restore sets
([09-operations.md](09-operations.md)), its deletion first asks `host.user.get` and removes the
account only when the agent names one in the uid range with the home of the row. A row without a
home, whose create was never answered, takes the home the panel gives the name today: under bare
names the path in the home root that `host.user.check` tells, and on a strict host, where the agent
does not tell the path of its root, a directory of the name `keel-panel-<name>`. Otherwise nothing is
removed and the log gives the reason. A lock, an unlock and a shell of a row without the mark ask the
same before they are sent, while the row is held. A shell changed while the account is being made is
applied by the create hook once it has made it. The create hook holds a transaction advisory lock on the name, `hosting_user.name:` and
the name, from its call to the agent until it records `on_host`, and a removal holds the same lock
while it looks and while it calls: when another row of that name has made its account by then, the
removal sends nothing and leaves a warning, and a create that finds its row deleted removes the
account only after it has let the lock go. A lock, an unlock and a shell leave by the id of the
row, each in a short transaction holding the row `FOR SHARE`, and send what the row says at that
moment: a suspended row is locked, an active one unlocked, and its shell is the one it holds.
A database or database user names its hosting user in the field `owner`, checked against the
caller's accounts on the server, its limit counted on that user's account; FTP logins carry no
prefix. The rows made before keep their names, homes and owners, which the panel reads from its
tables and never recomputes.
The same locks, row holds and `on_host` answers guard a database server reached through
`DbClient`, where the hook holds its transaction while the client waits on the server; the road
and its limits are in [05-modules.md](05-modules.md#the-panel-bundle). The agent sends a right as
`privileges.set` with the three flags of the grant row and the addresses of the login, not as a
`grant` of everything.

### MariaDB names and the journal

The agent tells its own databases and logins from the others by a journal on the same server:
`keel_agent.owned (kind, name, host, product, created_at)`, one row per database (`kind` is
`database`, `host` empty) and one per address of a login (`kind` is `user`), and
`keel_agent.seeded (product, prefix, seeded_at)`. Both are InnoDB tables the agent creates with
`IF NOT EXISTS` at the head of every script that reads or writes them, and writes only with the
fixed statements of `mariadb.exec`, as root over the socket. `keel_agent` is a reserved name and a
login of a product holds privileges only on its own databases, each named exactly, so a client
neither sees the journal nor writes it.

The journal is seeded once per product. While `keel_agent.seeded` has no row for the product, the
script inserts in one transaction the databases and the accounts `'<name>'@'localhost'` whose names
pass the strict rule under that product's `user_prefix` and which hold no global privilege beyond
`USAGE` and `GRANT OPTION` (the `access` bits of `mysql.global_priv`), then the row; a failure inside rolls the
whole transaction back, so the journal is untouched or complete, and the row makes every later
script skip the seed. A database an administrator makes later under the prefix stays out of the
journal. The mark lives with the data: a server restored from a copy without `keel_agent` is seeded
again from what it holds then.

A strict section sends every statement it sent before unchanged. `database.create`,
`database.drop`, `user.create` and `user.drop` also write or delete their row inside the same
compound statement, so a later switch to `names: bare` loses nothing; the other statements do not
touch the journal. `privileges.set` and the lists read the journal in both modes, and a strict
section takes the address `localhost` alone. A section switched back from `names: bare` to strict
acts on `'<name>'@'localhost'` alone again; its other addresses stay in the journal and in
`user.list` for the administrator.

Under `names: bare` a database or login name is 1 to 64 bytes of `[a-z0-9_-]`, does not start with
`-`, since a database name is also an argument of `mariadb-dump` and of the client, is none of
`mysql`, `information_schema`, `performance_schema`, `sys`, `keel_agent`, `root`, `mariadb.sys`,
`debian-sys-maint` and `PUBLIC`, compared without case, and does not start with the `user_prefix`
of another product. `database.create` and `user.create` run `CREATE DATABASE` and `CREATE USER`
without `IF NOT EXISTS` and answer `host.error.exists` for a database of that name or any account
or role of that user name; they answer `host.error.policy` when privileges of the server already
name it — a row of `mysql.db` whose pattern matches the database name or rows of `tables_priv`,
`columns_priv` or `procs_priv` for it, and for a login rows of `db`, `tables_priv`,
`columns_priv`, `procs_priv`, `proxies_priv` or `roles_mapping` for its user name — since MariaDB
keeps the grants of a database after `DROP DATABASE` and finds database privileges by user name and
client host, not by account, so such a row would hand the new object to someone else. Every other
statement needs the rows of the same product: the database for `database.drop`, `grant`,
`revoke`, `privileges.set`, `dump` and `import`, the login for `user.*`, `grant`, `revoke` and
`privileges.set`. `grant` and `revoke` act on `'<name>'@'localhost'` as before and need that row;
`grant` and `privileges.set` also refuse a login whose user name has an account or privileges at an
address the journal does not hold for the product. A name the journal does not hold answers
`host.error.policy` whatever it is.

The check and the action are one compound statement, `BEGIN NOT ATOMIC ... END`, in one run of the
client: a failed check raises `SQLSTATE 'KA001'` (`host.error.policy`), `'KA002'`
(`host.error.exists`), `'KA003'` (`host.error.not_found`) or `'KA004'` (`host.error.exec_failed`),
which ends the statement before anything changes, even under `--force`, and the answer carries the
reason without the script the client echoes on a failure. A statement over every address of a login
reads the addresses first, and its block checks that the journal still holds exactly those before it
acts. `dump` writes into the root `dumps` alone and `import` reads
from it alone. Both check in one run and start `mariadb-dump` or the client in the next, after they
gave the lock of the host back. Every other statement runs under that lock to its end, and
`database.create`, `database.drop`, `dump` and `import` of one database wait for each other besides,
so between the check and the copy, and while the copy runs, nothing can change the answer: only the
first two write the row of a database, in a journal only the agent writes. Inside a block an object
is made before its row and dropped before its row is deleted, so a stop of the server in between
leaves at worst an object without a row or a row without an object, never a row for something the
agent did not make. `database.drop` first revokes what the logins of the product's journal hold on
the database, then drops it together with the account that loaded its dumps; grants other accounts
hold on it stay, and a later create of that name is refused until the administrator removes them. Every
script that reads or writes the journal sets `NO_AUTO_CREATE_USER`, so none of its `GRANT` statements makes an account; the fixed session mode of
every script carries it as well.

`privileges.set { user, database, read, write, change, hosts }` describes the end state of a login on
one database: `read` grants `SELECT` and `SHOW VIEW`; `write` grants `INSERT`, `UPDATE`, `DELETE`,
`LOCK TABLES`, `CREATE TEMPORARY TABLES` and `EXECUTE`; `change` grants `CREATE`, `ALTER`, `DROP`,
`INDEX`, `REFERENCES`, `CREATE VIEW`, `CREATE ROUTINE`, `ALTER ROUTINE`, `EVENT` and `TRIGGER`; each
on `` `db`.* `` with underscores escaped, at every address in `hosts`. In a database an import has filled,
`change` grants `SHOW CREATE ROUTINE` as well (see "Loading a MariaDB dump"). The block first takes every
privilege on that database away, `GRANT OPTION` given by hand included, then grants the flags, so a
cleared flag removes its privileges and no flag leaves none. `hosts` is the address set of the
login, 1 to 32 addresses each named once: an address it did not have gets an account with the
password hash, the method and the lock of an existing address, copied inside the server for
`mysql_native_password` and `ed25519` (another method or a chain of methods is refused, and so is an
account with a `REQUIRE` clause or a resource limit, the refusal naming the setting, since the copy
would lose it), and an address left out loses its account. A new address holds privileges only on the database of the
call; the panel sets the others for each of its databases. `user.create` takes `hosts` as well,
`localhost` without it, and `user.password`, `user.lock`, `user.unlock` and `user.drop` act on
every address of the journal. The first three alter with `IF EXISTS`, so an address whose account
is gone from the server does not stop the others, and answer `host.error.not_found` when no address
of the journal has an account left.

An address is `localhost`, `%`, an IPv4 or IPv6 address in the canonical form MariaDB prints for a
client, an IPv4 network as `address/netmask` with a contiguous mask and no host bits, or a
lowercase host name, and never carries `_` or `%` inside, which MariaDB reads as patterns. MariaDB
11.8 reads neither the prefix form `10.0.0.0/24` nor a netmask for IPv6: such an account never
matches. MariaDB sorts the accounts by host, the most specific first — a literal name or address,
then patterns, `%` last — and for one host a named user before the anonymous one, and authenticates
a connection as the first account that matches. An anonymous account such as `''@'localhost'`
therefore takes a connection from `localhost` before `'alice'@'%'`: alice's password fails there,
and an empty one signs in as the anonymous account with that account's privileges. `%` never
widens anyone's access to the databases of a login; where an anonymous account exists it can only
keep the login from signing in, and the administrator removes the anonymous account. The agent
never names the anonymous user, and each database privilege names one database exactly.

`database.list` answers `{ databases: [{ name, bytes, present }], unassigned: [{ name, bytes }] }`
from one query under `max_statement_time` of 10 seconds: the databases of the product's journal
with `data_length + index_length` summed over their tables, `present: false` for a row whose
database is gone, and the databases no row of any product names, without the reserved ones. No
statement acts on an unassigned database. `user.list` answers `{ users: [{ name, hosts: [{ host,
present }] }] }`. Names travel as hexadecimal in the client's output, so no name of the server can
forge a row.

A login can come back with its former password, which neither the agent nor the panel knows. Two
statements carry the string MariaDB checks it against. `user.secrets`, without parameters, answers
`{ users: [{ name, method, secret }] }` for the logins of the product's journal that have an account:
the one at `localhost` in a strict section, otherwise the first address of the journal that has one,
since all addresses of a login share one password. A name the rules above refuse is left out even if
the journal holds it, so a reserved name, the account that loads a dump and a name under the prefix
of another product never appear. `method` is `mysql_native_password` with `*` and 40 uppercase
hexadecimal digits or `ed25519` with 43 characters of base64; a login that signs in another way, by
several methods or without a password is answered by its name alone. `user.restore { user, method,
secret, hosts }` is `user.create` with `IDENTIFIED VIA <method> USING '<secret>'` in place of the
password: the same names and addresses, the same refusals and the same rows of the journal, so it
never takes a login that exists. Any other method or a string of another form is refused before a
query (`host.error.args`). A refusal never repeats the string, a client that fails after it printed
rows is quoted without them, and neither the journal of the agent nor the audit of the panel holds
the arguments or the answer of a statement. `REQUIRE` and the resource limits an administrator set by
hand do not come back with the login. `ed25519` needs its plugin on the server; without it "Retry"
fails until a new password is typed.

The panel seals what `user.secrets` answers with its data key, like the password of a database
server, and only the backup of the panel carries it
([09-operations.md](09-operations.md#backup-and-restore)). A login a restored panel does not find is made
with `user.restore` when somebody presses "Retry", never by itself, and the panel erases the string in
the same write that records `on_host = true`.

An orphan is an object a stop of the server left without its row between `CREATE` and the row. An
orphan database shows among the unassigned ones; an orphan login makes a create of its name answer
`host.error.exists`. The agent reaches neither: the administrator drops it, or gives it to the
product with `INSERT INTO keel_agent.owned (kind, name, host, product) VALUES ('database',
'<name>', '', '<product>')`, for a login one row `('user', '<name>', '<host>', '<product>')` per
address. A row whose object is gone shows as `present: false` and gives way to the next create of
that name.

### Loading a MariaDB dump

`import` first checks the database in a run of the client of its own. It answers `host.error.exec_failed`
with the reason when a table of the database has a foreign key to another database, or when the dump has
functions or triggers while the server writes a binary log without `log_bin_trust_function_creators`. The
refusal changes neither the database nor its loading account and ends no session.

A dump that passes is loaded as an account of the one database it goes into:

1. The agent makes the account `keel.definer.<database>`@`localhost` anew, with a random password and
   the privileges behind `read`, `write` and `change` of `privileges.set` on this database, and
   nothing else.
2. The client runs as `nobody` through `setpriv`, with `--comments` and `--local-infile=0` besides the
   options every client gets, and reads the dump from stdin. The password reaches it in `MYSQL_PWD`. An
   option file open to that user must not set a `password`, since the client prefers it.
3. The first byte of the dump is passed on once the client has signed in and the agent has locked the
   account. The session that is open goes on, and no other can begin, so a stop at any later point
   leaves a locked account. A client that has not signed in within 30 seconds fails the import before
   the database changes; the usual reasons are a `password` in an option file of the client and an
   `init_connect` of the server that fails for this account.
4. On the way the agent takes out `DEFINER=` with its account at the beginning of the lines
   `mariadb-dump` puts it on, so the views, triggers, routines and events of the dump belong to the
   account. It also takes out the first line, which only turns on the sandbox the client already has
   and which some releases of the client refuse under `--binary-mode`.
5. After a dump that loaded whole, when the database has procedures or functions, the agent gives
   `SHOW CREATE ROUTINE` on it, a privilege MariaDB has since 11.3, to every account whose own row for
   this database in `mysql.db` has `ALTER ROUTINE`. The routines belong to the loading account, and this
   privilege lets those accounts read and copy their text. A `privileges.set` with `change` gives it to
   its login too, as long as the database has a loading account. `privileges.set` without `change`,
   `revoke`, `database.drop` and `user.drop` take it away with the others.
6. When the import fails, the agent ends what the account still runs. The answer keeps the key of the
   failure and says either that the database is unchanged or that it holds at most a part of the dump.
   In the second case tables of the dump stand next to those the database had before.

The account stays, since the objects of the database work through it, also while it is locked. It is
in no list of logins, its name is not one a product can ask for, and `database.drop` removes it. An
import into a database made again makes it again.

A view in the dump that reads another database, or a foreign key to one that only the dump has, ends the
import with the error of the server on the way.

A procedure, function, trigger or event that uses another database loads, but it runs with the rights of
the loading account and fails until somebody with rights on both databases creates it again. A procedure
or function with `SQL SECURITY INVOKER` runs with the rights of whoever calls it and is not affected. The
answer names up to 20 of the affected ones in `usesAnotherDatabase`, such as `["procedure p", "trigger t"]`,
and leaves the field out when there are none. The agent looks in their text for the names of databases on
which an account of this database also has rights in `mysql.db`, so it names no others, and it can name one
that only has a table or an alias of the same name. The grant and the list after a loaded dump are two runs
of the client, and neither fails the import: each writes its own warning to the log of the agent. On
MariaDB before 11.3 an account does not see the text of the routines after an import.

### PostgreSQL dumps

`host.postgres.dump` runs `pg_dump` as the system user of the cluster, `keel-panel-pg`, over its
socket; the port is the one the socket carries, and a cluster without a socket answers
`host.error.unavailable`. The first question is the version: a cluster that is not PostgreSQL 17
answers `host.error.unsupported` before anything is changed. The format is `custom`: `pg_restore`
sends its statements to the server itself, so the meta-commands of `psql`, `\!` among them, mean
nothing to it, while a plain dump would have to go through `psql`. It is not compressed, since the
archive of a site is. A table locked for more than 30 seconds fails the dump. The dump takes no
privileges: the import gives the logins what the panel gives, and what a client granted or revoked
with SQL inside the database is not kept.

A dump is a program of the client, whatever its seal says: the client wrote the functions, triggers
and defaults in it. `host.postgres.import` therefore never runs it with the rights of the cluster:

1. The superuser makes a role `keel.restore.<key>.<mark>` with a random password for this one import
   and an empty database of the same name, with the encoding and the locale of the present one, owned
   by `<name>_owner`. `<key>` is the start of the SHA-256 of the name of the database, `<mark>` is
   random. The role holds nothing except `SET ROLE` to that owner, and its password is valid until an
   hour after the time the import gets, by the clock of the server, so a role a stop of the agent
   leaves behind signs in to nothing after that. The database is created closed to
   every connection and opened in the transaction that takes `CONNECT` from `PUBLIC` and gives it to
   the role, so no other client of the cluster gets in at any moment.
2. `pg_restore` runs as the system user `nobody` and signs in over `127.0.0.1` as that role with
   `--role=<name>_owner --no-owner --exit-on-error`, so every object belongs to the owner. A dump
   that says `RESET ROLE` is back at the empty role, never at the superuser, and `COPY ... FROM
   PROGRAM`, server files, untrusted languages and extensions that need a superuser are refused.
3. The same role gives the logins of `access` what the panel gives at that level, on the present
   objects and by default on later ones. A login that may no longer connect to the present database
   gets nothing.
4. The superuser, connected to `postgres` and never to the restored database, disarms the role in
   one transaction with the exchange: it takes the owner, the sign-in and the password from it, copies
   the grants, the settings per login and the connection limit of the present database, ends the
   sessions of both and renames the two. The exchange is refused when the name belongs to another
   database than at the start.

A role is visible to every client of the cluster while it exists, and a client can grant it a right
on an object of its own, after which `DROP ROLE` fails; the dump itself can give the role a password.
So nothing rests on the removal of the role: it is disarmed first and dropped apart from that. A role
that cannot be dropped stays without a sign-in, a password and a membership, its name is never used
again, and the agent logs a warning.

The replaced database and the role are removed after the exchange, one statement at a time: an error
in one is logged and stops neither the rest nor the operation. What a stop of the agent leaves,
databases `keel.restore.*` and `keel.replaced.*` and roles `keel.restore.*`, the next agent removes
the same way once it has started, and so does the next dump or import of the same database; no name
the panel gives carries a dot.

The starting agent does this beside its work. It looks every minute until the cluster runs, lists
these names and the databases in one statement and removes each of the names by itself. A name whose
`<key>` is that of a database is removed while the agent holds that database, and passed over when a
dump or an import holds it, which removes such names itself. A name whose database is gone belongs to
no import that runs, since an import needs its database from the beginning to the end, and a later one
has another `<mark>`. On a host whose policy does not allow the program `postgresql` nothing is looked
for.

The two operations stand outside the lock of the host, since the code of a client runs in them: a
constraint or a materialized view that sleeps would hold every other operation. Each takes the object
of its own database instead ("Locks and the answer limit"), so different databases do not wait for
each other, and what is removed is only what carries the `<key>` of that database. The limit
`mariadb-dump`, which the dumps of both engines share, so that an `agent.yaml` that names no other
needs no change, bounds the whole operation, the wait for the database included: what is waited is
missing from the time of the copy, and when the limit ends during the wait the answer is
`host.error.busy`.

One database gets less than that where it is small: 15 minutes and a second for every 2 MiB, at most
the limit. The size is the present one for a dump and the larger of the present one and `size` for an
import, and the time runs from the moment the size is known. The backups and restores of all sites
share one queue, so without this a small database whose index or view sleeps would hold every other
site back for the whole limit. `host.error.timeout` says how long the database got and why. An
exchange that has begun before the end gets up to 10 minutes and a removal up to 5, so an answer says
what the database holds.

A lock another session keeps on the database is waited for up to 60 seconds. After that the import
answers `host.error.busy` and the database stays as it was.

Until the exchange the present database serves its sites unchanged, so a dump that fails, a limit
that passes or a stop of the agent costs it nothing. A full disk does: the copy lies on the volume of
the cluster, and a volume without room stops the writes of every database on it. The import is
therefore refused with `host.error.no_space` before it starts unless that volume has one and a half
times the size the database had when it was dumped, and 1 GiB more; the size comes from
`manifest.json` of the archive. A dump asks the volume of `dumps` for the present size and 1 GiB more.
Imports of several databases at once ask separately, and none of them counts the others.

### What `panel` places on the host

The `panel` bundle of M5 is the first product whose modules render into many roots; its section of
the shipped policy above grants what it needs, and `install.sh --product panel` creates the roots
and configures the daemons ([09-operations.md](09-operations.md)). Every per-tenant path is keyed
by a row id or an account name the agent checks, never by a domain or an address a customer
typed:

| Module | Roots | Templates, checks and services |
|--------|-------|--------------------------------|
| `hosting-users` | homes under `www` | `host.user.create` and `modify`; the file manager through `host.home.*` and `transfer`; `HostingHomes`, which makes the document root of a new site through `host.home.mkdir`, `list` and `write` |
| `hosting-web` | `vhosts`, `pools-8.2`, `pools-8.3`, `pools-8.4` | `panel/nginx-site.conf.j2` checked by `nginx.test`, `panel/php-fpm-pool.conf.j2` by `php<version>-fpm.test`, reloading `nginx` and `php<version>-fpm`; the pool's socket is named after the site id, since a unix socket path holds 107 bytes and php-fpm cuts a longer one; the server block carries `disable_symlinks if_not_owner from=<home>`, so a tenant never serves another tenant's files through a link, the document root and the directories above it included (see below), and a suspended site answers `403` inside `location /`, after the challenge location; a site with a `target` forwards `location /` to an application of a near address, which the template checks itself (see below); the document root and its first page are made as the hosting user before the server block; the row keeps `php_applied`, so the pool of the previous version is removed only after the server block points at the new one |
| `hosting-ssl` | `certs` (`keel-panel-<id>.crt` `0644` and `.key` `0600`, a fresh id per installation so the previous pair stays valid until `nginx -t` accepts the new block), `acme` (`keel-panel-<token>`, served by a regex location through `alias` and removed when the order ends) | the server block again with `listen 443 ssl` |
| `hosting-db` | `dumps` | `mariadb.exec`; the `exec_allow` entries `mariadb` and `mariadb-dump` |
| `hosting-mail` | `mail` (the maps `keel-panel-domains`, `keel-panel-mailboxes`, `keel-panel-aliases` and `keel-panel-senders`), `dovecot` (`keel-panel-passwd`, owned by `dovecot`, `0640`), `maildirs` (`keel-panel-<mailbox id>`, owned by `vmail`) | `panel/postfix-map.j2` checked by `postfix.check`, then the `exec_allow` entry `postmap` and a reload of `postfix` while a rebuild is pending; `panel/dovecot-passwd.j2` checked by `dovecot.check`; passwords as `{ARGON2ID}` hashes with `m=19456,t=2,p=1`, which the libsodium build of dovecot verifies; the backup of the maildirs through the `exec_allow` entry `mail.archive` with a `dest`; the contributed operations `hosting.mail.key.*` and `hosting.mail.sign.*` of the class `mail_signing` (see "The keys that sign the mail") |
| `hosting-ftp` | `ftp` (`keel-panel-passwd`, one `login:hash` line per active account, SHA-512 crypt with 5000 rounds, as `pam_pwdfile` reads through crypt(3)), `ftp-users` (an account root: one file per login, whose `guest_username` maps the session onto the site's hosting user and `local_root` sets the chroot) | `panel/vsftpd-passwd.j2` and `panel/vsftpd-user.conf.j2`, both root's with mode `0600` and checked by `vsftpd.check`, which parses the configuration and exits at the version flag before binding; vsftpd reads both at each login, so nothing is reloaded |
| `hosting-backup` | `backups` (`keel-panel-<backup id>.tar.zst` with `manifest.json`, `files/`, `databases/<name>.sql`, `postgresql/<name>.dump` and `mail/<address>/`), `dumps` | the contributed operations `hosting.backup.pack`, `hosting.backup.unpack` and `hosting.backup.vouch` of the class `backup`, which the section grants with the roots it may reach (`archives`, `homes`, `maildirs`, `dumps` and, for an archive that comes back, `transfer`, the root of that name when the key is missing) |
| `hosting-services` | none | `host.service.*` over the policy's one `services` list, shared by every product |

The pairs under `certs` are not in the backup of the panel, so `hosting-ssl` compares the
certificates a restore brought back with the host. Its source `hosting_certificate.confirmed` makes
every restore, of an older archive too, forget the column `confirmed` of `hosting_certificate`; an
installation and a renewal set it, and the migration that adds it marks every row, so an update of
the panel compares nothing. After the start the panel reads the names of `certs` once with
`host.fs.list` and looks at the rows that are installed and not marked:

| On the host | The row |
|-------------|---------|
| both files of the row | gets the mark and nothing else |
| not both, but the server block of the site names another whole pair of this root | takes that pair and its expiry and is `active` again: the certificate was renewed after the copy was made, and the site keeps TLS |
| anything else | `installed` and the expiry are cleared, so nothing reports the certificate as expiring, and the site is rendered without TLS and opens over http |
| no answer, or an error in place of the list | stays as it is with its server block and is compared again after 2 seconds, then with growing pauses, at least every 5 minutes |
| a list, but a server block that cannot be read | stays as it is and is compared again after 2 seconds, then with growing pauses, at least once an hour |

The source of a certificate, the directory or an upload, is the one of the copy even when the pair in
force is newer: if it was changed after the copy was made, issue or upload the certificate again. A
certificate first issued after the copy was made has no row in the restored panel and is issued or
uploaded again too.

An uploaded certificate whose files are gone goes into `error` with `hosting.certificate.error.lost`:
the panel never had its key anywhere else. One from an ACME directory stays `pending` with
`hosting.certificate.error.awaited`, and the cron job `hosting.certificate.reissue`, which looks every
ten minutes and orders ten certificates at most each time, orders it again once the server block of
the site is on the host. The next order of the same certificate waits an hour, then 2, 4, 8, 16 and 24, and
`reissue_at` and `reissue_tries` keep that over a restart; the pause is written before the order
starts, so an interrupted one counts. The panel does not ask where the domain points: the directory
finds out, and its answer is in the log of the task. Only its refusal of the domain leaves the row
`pending`; any other failure, an account that does not open, a directory or an agent that does not
answer, puts the row into `error` with its reason, and the orders go on with the same pauses.
"Renew now" orders at once, and the next order of the panel comes no sooner than an hour after it.
While the web server is turned off nothing is ordered; the nightly renewal and the turning on take
the same place in the queue, so one certificate is not ordered twice.

A first certificate that was still `pending` when the panel stopped goes into `error` at the next
start. An ordered one has `hosting.certificate.error.interrupted` and takes its place in the same
queue; an uploaded one has `hosting.certificate.error.upload_interrupted` and waits for a new upload,
since its key was kept nowhere. What counts is the last thing that was asked for: an order after a
refused upload and an upload after a refused order change the source of a row that has no certificate
installed, while an installed one keeps its source until another takes its place.

When a server block with a new pair is refused, the row takes back the certificate it had and the
block is written again with that one. The new files go only after the agent has shown that the block
in force does not name them; when it does not answer, they stay.

A site with a certificate answers a plain http request with `301` to the same address on https,
under every name it has. Three kinds of requests stay on http: the check of the directory under
`/.well-known/acme-challenge/`; one whose `X-Forwarded-Proto` says https, since a proxy in front has
already ended TLS and the answer would loop; and all of a site whose own lines hold
`set $keel_to_https off;`. The server block sets that variable before the own lines of the site and
reads it after them, so a `return` of the site itself goes first, and a request that a `break` or a
`rewrite … last` of those lines ends stays on http too. The names of the site are not compared with
those of the certificate: one added after the issue opens with a warning of the browser until
"Renew now".

A site whose own lines of configuration send http to https, a `return 301 https://…` for one, does
not open while it has no certificate: https is closed, and the check of the directory over http is
sent there as well, so nothing is issued. Take that line out: the panel sends http to https itself
once the certificate is there.

The rules the review of M5 settled for these files: the archive walk goes by descriptor, `openat`
with `O_NOFOLLOW` one directory at a time, so a link swapped in during a backup is archived as a
link and never followed, and it takes a regular file only when the owner of the walked tree owns
it, whatever its link count, so a hard link to another owner's file never reaches an archive
without relying on `fs.protected_hardlinks`. A restore writes files as the owner of the home and
mail as the owner of the maildirs with the mode masked to `0775`. The agent records the SHA-256
of every file it produces for a restore in a sibling `.<name>.sha256`, owned by the agent with
mode `0600` in the root-only directory of the file, which no operation can name; `pack` refuses a
dump whose bytes differ from its digest, `unpack` refuses an archive without its digest or with
other bytes before anything of the home changes and extracts from a root-only copy made while
hashing, so keel cannot rewrite the archive between the check and the extraction. The archive
belongs to the admitted uid with mode `0600` inside a root that stays root's with `0711`, for
which `AgentScope` carries `caller_uid`. Packing and unpacking end at the limit `mariadb-dump` like
the dump of a database, and an archive given up at it leaves no file. `pack` refuses a home without
the document root with `hosting.backup.error.no_root` and leaves no file either, since an archive of
nothing would count as a backup and push out a good one; an empty root is packed. The archive
belongs to `keel`, which can make it any size, so before the copy starts and after every 64 MiB of
it the agent looks at the free space of the disk the copy is on, and answers `host.error.no_space`
when less than 1 GiB is left to ordinary users: the copy is gone, and nothing of the home, the dumps
or the mail has changed.

The mail of an archive, everything under `mail/`, holds directories and regular files alone. All mailboxes
of the server belong to one user of the system, so nothing in a mailbox may lead out of it. `pack` leaves
out whatever else lies in a maildir, a link above all. `unpack` never writes such an entry, a hard link
included: an archive of another server that has one is refused with `host.error.policy` at that entry, and
one of this agent comes back without it, which the agent names in its journal.

The regular files of another owner that stay out are counted, and so is what stays out of the mail for
its kind: `pack` answers `leftOut`, the number of them in the site and in its mail, and `leftOutFirst`,
the path of the first of them from the root of the site or of the mailbox, cut to 256 bytes and with
everything that cannot be printed replaced. A file that went away during the walk and a socket or a
device of the site are not counted, and an agent that does not count sends neither field. A site of which
not one regular file went in while some stayed out is refused with `hosting.backup.error.strangers` and
leaves no file, for the same reason as one without its document root; its mail has no say in that.

An archive that left the server comes back without the digest beside it, and `keel` cannot say
which archive is the agent's. The agent therefore signs what it made.
`hosting.backup.vouch { archive }` reads the recorded digest of an archive under
`archives` and answers `{ digest, bytes, tag }`: the digest, the size of the file now and the tag of
the digest for the purpose `keel archive v1`. It does not read the archive again; who sends it away
hashes it on the way and compares. `bytes` is for reference and is not under the tag: the agent keeps
no record of the size, and the file belongs to `keel`. Archives made before the agent had a key are
signed as well, and one without a digest is refused as `unpack` refuses it.

`unpack` takes the two back in the optional field `outside: { digest, tag? }`. The archive then lies
in the root `transfer`, a directory of `keel`, under the same name. The agent checks the form of the
fields before it opens anything, opens the archive without following a link or waiting
for a pipe, refuses what is not a regular file and copies no more than the size it had then, within
the limit. The copy is a file without a name in `archives`, where only `root` writes, and its digest
decides before anything of the home, the dumps or the mail changes: other bytes are refused with
`host.error.policy`, whatever the tag says.

The tag says who made the archive, not what may be loaded from it. With a tag of this agent it is its
own. Without a tag, with one of another agent or of an earlier key, and on a host whose agent has no key
yet, it is an archive of another server, and the answer carries `foreign: true`. Only the agent decides
that, and no field of the request can say otherwise. An archive of another server is unpacked as well,
because that server may be gone, and nothing of an archive gets more rights for its tag: the files are
written as the owner of the home, the mail as the owner of the maildirs, and every dump is loaded with
rights to its own database alone, also one the agent made itself (see "Loading a MariaDB dump" and
"PostgreSQL dumps").

An archive is read with these limits. The agent packs a site of any size, so what it made itself has to
come back, and the first two hold only for an archive of another server:

| What | Limit |
|---|---|
| names, links and extended headers before one entry, together, in an archive of another server | 64 KiB, counted before they are read into memory |
| entries in an archive of another server | 5 million |
| a file with holes | refused, since no agent packs one |
| a time the clock of the host cannot hold | the file keeps the time of the restore |
| free space, while the archive is written into the home, the dumps and the mail | 1 GiB stays free, as for the copy before; the restore ends with `host.error.no_space` and what was written by then stays. |

The tag names neither the archive nor the home it was made from. A `keel` that was taken over can
therefore still bring back any old archive of this server that the agent vouched for, that of a
deleted site among them, and unpack its files, dumps and mail into another site of the same server.
It cannot change what is in the archive. An archive such a `keel` makes itself is one of another server: it
puts files, mail and data into the sites and databases of this panel, which that `keel` can change
anyway, and reaches nothing else of the server.

**One rule and its exceptions.** `hosting_backup_rule` holds one row for all sites: whether it is on,
when it runs, how many copies stay on the server (0 to 30), how many in the storage (0 to 365) and
which storage. Without a row, or with the rule off, only sites with a schedule of their own are backed
up. A row of `hosting_backup_schedule` is an exception for one site. With `mode` `own` the site has its
own time, and each of its numbers may be its own or, when it is `NULL`, that of the rule; the number on
the server falls back to `keep`, which the client sets. With `mode` `off` the site is not backed up by
schedule, and `next_at` of its row is in the year 9999. A backup by hand is still possible, both for
such a site and while the rule is off: nothing is sent then, and the server keeps the number of the row
or of the rule, but at least 7. An exception
sends copies to a storage of its own only with a number of its own, and 0 copies on the server need a
storage and at least 1 copy there. One function without side effects, `Plan::of`, makes the plan of a
site out of the two rows. A backup reads the plan when it starts and keeps the storage in its row,
together with the number of copies the plan wanted there (`keep_remote`).

**On the way to the storage.** After an archive is made, the agent vouches for it, and the digest, the
tag and the row of the copy are written in one transaction. The copy carries the domain, the names of
the databases and mailboxes, the time and the tag, so it can be understood without the row of the
backup. A failure here never harms the backup: it stays `active`, the reason is in `unsent`, which only
an administrator sees, and the hourly job tries again. An archive without a recorded digest is not
tried again.

**Two counts.** The copies on the server and those in the storage are counted apart:

| Where | What stays | What happens to the rest |
|---|---|---|
| server | the newest whole archives, as many as the plan says | removed when the copy arrived or has no storage to go to; kept while the copy is on its way, at most two of them |
| storage | the newest copies that arrived, as many as the plan says now or `keep_remote` of the newest of them, whichever is more | removed through `Copies::forget`; when the plan sends nothing, nothing is removed |

What is extra goes only after a new backup of the site succeeded. The hourly job just finishes the
sending: while the plan of a site names a storage, it removes from the server the extra archives that
arrived there and from the storage the extra copies. It never removes an archive that did not arrive,
and without a storage in the plan it removes nothing. So a rule that is turned off or the mode `off`
removes nothing by itself. A smaller number for the server removes from the server only what arrived in
the storage.

The number for the storage goes up at once and down only with a new copy. After it was made smaller, or
a schedule with a larger number was deleted, the newest copy that arrived still carries the larger one,
and the storage keeps that many. The first copy that was made under the smaller number and arrived
brings it into force. When the newest copy that arrived has no number, because its backup was made
while the plan named no storage, nothing is removed from the storage.

An archive that is being sent now is not removed. It takes one of the two places of those on the way.
When there are too many, those whose copy is in `error` go first, since such an archive is missing or
damaged, and then the oldest that waits. So a storage that is down does not fill the disk. The problem
`hosting.backup.problem.unsent` names the site until nothing waits any more.

Counting never removes the newest whole copy of a site from its last place, whatever the numbers say.
That also holds with 0 copies on the server when the agent refused to vouch for the newest archive.

A backup with a `left_out` above 0 is incomplete. While every newer copy is incomplete, the newest full
one is kept in the same way, on the server or in the storage, wherever it lies, so at most one more copy
stays than without this. It goes by the usual count once a newer full copy stands. `left_out` is `NULL`
in the rows of an older agent, and such a copy counts as full. What a person deletes is deleted.

The plan and the places are read again before every file that is removed. The file goes before its row
changes, and no transaction waits for the agent. Then the rows of the site are locked, the decision is
made once more, and only a copy that is extra both times is removed from the storage. After a break in
between the row still names an archive that is gone; it is settled with the next count that finds it
extra. The row lives as long as one of the two places has the copy, `local` says whether the server
does.

**A site that waits for its restore.** After a restore of the panel a site can stand in its tables
while its hosting user is not on the server: the comparison
([09-operations.md](09-operations.md#backup-and-restore)) left the user in `error` with
`hosting.user.error.missing` or `.taken`. Each such site gets a row in
`hosting_backup_rebuild`, and a user without sites gets one with `site_id` `NULL`. `HostingUsers::absent` and `::unconfirmed` name the
users, `Sites::of_users` their sites. The rows are written after the start until no user is left to
compare, at the head of the hourly job, and by `hosting.user.repair` in its own transaction, so a user
made again by "Retry" with an empty home does not hide that the files are not back. On a server that
has all its users there are no rows.

| `state` | Meaning |
|---|---|
| `waiting`, `queued`, `running`, and `failed` of a site that is not `live` | the site is not back, or it is being restored once more: the rule, a schedule of its own and "Run now" pass it over, a backup by hand is refused with `hosting.backup.error.waits`, and the hourly job neither sends, removes nor counts its copies |
| `done` | a copy of the site was restored whole, or the user without sites is on the server again |
| `partial` | a copy was restored that is incomplete or has databases or mailboxes the server did not take, or this server has no PHP of the version of the site. The site is live and backed up as usual. While data is missing, its copies from before the return are held |
| `failed` of a site that is `live` | a repeat failed, so its files may be half replaced. It is backed up as usual, and all its copies are held until it is repeated or accepted |

The hourly job also leaves alone the copies of the sites whose user is absent or not compared yet, row
or no row. A restore started by hand settles the row and keeps in it the copy and the databases that
came back; another restore adds its databases to them. A row goes with
its site, its user or its account. Only a row that names databases outlives its site, as `done`: it
stays while another row of the same user is not `done`, so that the plan below does not give those
databases to another site, and goes with the first look after that. `keel restore` runs the source
`hosting_backup.rebuild`: rows in `done` go, a row that is `live` is `partial` without its step and its
task and keeps what came back and when, since on the same server the site is live, and every other row
is `waiting` again. On a new server the comparison finds the user absent, and then, as at every look
that writes the rows, a `live` row that no task holds becomes `waiting` without what came back. While it
lacks data it keeps `missing` and `returned_at`, so a second rebuild releases no held copy; a row that
lacks only PHP starts from the beginning. So nothing begun before the copy was made goes on, and a site
that was still waiting when the panel was backed up stays protected, also when its user was already made
again by then.

**A site that came back in part.** Such a site is live and people write to it, so the rule, a schedule of
its own, "Run now" and a backup by hand make copies of it as usual. The last copy with what is missing must
not be pushed out by copies without it, so its copies from before the return are held until a restore makes
it `done` or an administrator accepts it. `returned_at` is the moment of the first return with
data missing; no later restore moves it. A backup with a `created_at` up to it is held: it is sent to the storage if it was on its way or
somebody sends it, but counting neither counts nor removes it, on the server or in the storage, and the
numbers of the plan are for the copies after the return alone. A held copy goes only with a person who
deletes it, or with its site, user or account. When the site is settled, everything follows the rule again.

When only PHP is lacking, `missing` names nothing and a new copy loses nothing, so no copy is held. A
row from before the column `missing` has an empty object there: what it lacks is not known, so its
copies are held. A row from before `returned_at` has the time of its last change there, which is not
earlier than the return, so rather more is held than less.

`live` says that a copy of the site came back to this server, and `broken` that a restore of the task
began or failed after that and has not come to its end. While both are set, counting removes no copy of
the site at all and a repeat takes only a copy made up to `returned_at`, also when only PHP is lacking, and also when the repeat was cancelled and the row is
`partial` again. A site the task gives back is `partial` when it is `live` and `waiting` when it is not.
One whose repeat fails is `failed`, keeps `returned_at` and can still be accepted. After a second
rebuild the site is not `live` until it comes back, so the ordinary press takes it, from its newest
copy.

The column `missing` keeps what the last restore left out: `databases`, `postgres`, `mailboxes` and the
number of `files` the copy itself lacked. A restore, by hand or by the task, makes the row `done` only
when its copy was made up to `returned_at` and everything in `missing` came back with it. A database
that came back with another site of the user counts as back. What an older copy does not have stays in
`missing`, next to what that copy left out itself, and the site stays `partial`. The panel knows only
the number of the `files` and not their names, so no restore proves that they are back: such a site is
settled by an administrator who accepts it.

A copy made after `returned_at` cannot hold what was missing; at most it has an empty database of that
name. So a restore from it takes nothing out of `missing` and leaves the site `partial` with the same
copies held. A missing database it brings is written in `late` as well, for this site or another of the
user: it is given to no other site, does not count as back, and a repeat with `partial` brings it once
more, from a held copy.

- `hosting.backup.rebuild.accept.preview`, for administrators, takes the id of the `site` and answers with
  the confirmation (`ConfirmPreview`): the names of what did not come back in `items`, and in `banner` that
  the rule starts to remove the copies from before the return. A database that came back with another site of the user is not
  named, and PHP is looked up at that moment.
- `hosting.backup.rebuild.accept`, for administrators, takes the same `site` and makes the row `done`. The
  databases that are back stay in it. A row that is not `partial`, and not `failed` while `live`, is
  refused with `hosting.backup.rebuild.error.not_partial`, an unknown one with `.gone`. While the user of the site is
  not on this server, `accept` and its preview are refused with `.user_away`: before the users are compared
  with the host, after the comparison found the user missing or its name taken, and until it is made again.

A site without a copy does not wait, since there is nothing to restore it from and nothing to protect. Its
row is marked `lost`: it stands in the plan as a site that does not come back, also after its user was made
again, and it blocks no backup and no counting. A row in `waiting`, `failed` or `partial` whose last copy is gone is
marked with the next look, at the latest in the hourly job. The mark goes when a copy is found while the
user is still away, or with a restore by hand. Once the user is there, a new copy can only be one of the
empty site, so it brings nothing back.
A site counts as having a copy when one of its backups in `active` is not `local`, names a storage, has
a row in `backup_copy` in any state, or has its archive on this server. Of a `live` site that lacks data or is `broken` only those from before the return count, since a later one brings nothing back. The storage itself is not asked,
so a copy that may be there counts as being there. Only an archive that was not found is missing; one that
cannot be looked at counts as there.

**The plan of a restore.** `hosting.backup.rebuild.plan`, internal and for administrators, says of every
site that waits whether it comes back: `ready`, `short` or `barred`, with the reasons as translation keys.
It changes nothing and is computed anew each time. It tells of a press without `partial`: a site that is
back in part stands there with its state and without a copy, and the databases of its newest copy wait for
it like those of a `barred` one.

- The copy is the newest one this server can open, and for a `live` site that lacks data or is `broken` the newest made before
  the return, since a later one lacks what is missing; the databases go by the same copy. A copy
  opens when it is an archive that is here, or a copy in the state `stored`. A copy whose key or whose
  storage secret the panel cannot unseal (`Copies::locked`) is passed over. When the storage of the newest copy that opens is `down`, the site is `barred` rather than taken
  back to an older copy.
- A site is `barred` when `hurdles` of `hosting-users` finds that its user cannot be made: the name or the
  home is taken on the host, or the account is suspended. It is `barred` too when no copy is left or none
  opens, also when it has no row because it never had a copy.
- It is `short` when `Sites::php_lacking` finds no FPM service of its PHP version, when its copy is
  incomplete, or when a PostgreSQL database of the copy has no working database or no cluster here.

A copy holds every database of the hosting user and not only those of the site, so the plan gives each
database to one site: the one with the newest chosen copy that has it. A site that is `barred` because its
storage is `down` or its copy does not open takes part with that copy: its databases wait for it, and a
site with an older copy that has them is `short` without them. A database that already came back
with any site is given to none, also not to its own site when that one is restored again, except what is in `late`. `hosting.backup.apply` takes the share of its site as
`share` and leaves the other databases of the copy alone; without `share` it restores all of them. A
restore with a share is whole when its share came back and `held` in it is empty: `held` names the databases
of the copy that wait for another site, and the site is `partial` without them. A site that waits is `partial` when this server
has no PHP of its version.

**The task of a restore.** `hosting.backup.rebuild`, for administrators, brings back everything that waits.
Under the locks of the rows it puts every row in `waiting` or `failed` into `queued` with the id of one
task and starts `hosting.backup.rebuild.run`. While a row is `queued` or `running` a second press is
refused with `hosting.backup.rebuild.error.running`, and without a row to take with `.none`. The press
takes a site that is back in part, `partial` or `failed` after it was, only with the parameter `partial`,
which is `false` by default: such a site is live, and its copy is older than what changed on it since. It
asks nothing of the host, since it holds a transaction; the task makes the plan and gives the rows that
are `barred` back to `waiting` or `partial`. It works in this order:

1. A copy that has to be fetched needs twice its size and 1 GiB free in the root `transfer`, the rule of
   `Copies::fetch` (`room_for`). A site whose copy does not fit is `failed` before anything is changed, and
   the room is asked for again before each site. An archive that is here is measured by the agent while it
   unpacks.
2. The users, one by one, with `hosting.user.repair`, until each is there or has an error. An error fails
   the sites of this user alone. The user of a site without a copy is made as well.
3. The databases of these users on MariaDB of this server: `Databases::compare` finds at once what the
   hourly job would find, then `hosting.database.repair` and `hosting.database.user.repair` make again what
   is in `error`. What cannot be made is a line of the journal, and its site comes back as `partial`.
   When the comparison itself fails, the restore of a site with a database that is not there ends with an
   error.
4. The sites, one by one, the newest copy first, with `restore` inside the task and the share of the plan.
   The plan is made anew before each site. A site that is no longer `queued` and not back, for example one
   that failed or came back in part in this task or a `partial` one the press did not take, holds its databases like one that is `barred`. A site goes on only when its row is still `queued`, so one that
   was restored by hand or deleted meanwhile is passed over. An error makes the row `failed` with its key,
   and the next site follows.
5. The server blocks of all sites of these users are drawn at once (`Sites::refresh`).

The state is in the rows, not in the task. The task is resumable: after a restart of the panel a row in
`running` is `queued` again and its site is restored from the beginning, and no settled row is touched. A
cancel fails the site whose copy is being fetched, with `hosting.backup.rebuild.error.stopped`; a site past
that point comes back to its end, and the rest waits. A next press takes what is `failed` or
`waiting`. With `partial` it also takes the sites that are back in part: their files and letters are unpacked
once more from the newest copy made before the return, over what changed since, while the databases that are back are left as they
are, except those in `late`. So a site whose database came back later with another one is `done` after such a press. Rows stay with their databases, so
an older copy never overwrites them. Rows of a
task that is gone, for example one cancelled before it began, are freed at the next press and in the hourly
job.

The task has the rights of who started it, limited to these three repairs and to itself. It shares the
queue `hosting.backup`, so no backup and no restore by hand runs beside it.

**The screens of a restore.** `hosting.backup.rebuild.list`, for administrators, has a row for every site and
every user without sites that waits for its restore or came back with the last one: the rows of the table and
those the plan finds without a row. `state` is `ready`, `short` or `barred` of the plan for a row in
`waiting`, else the state of the row. `reason` holds the reasons of the plan, the step of a `running` row, the
error of a `failed` one, or what is missing of a `partial` one. A `done` site that forwards has as its
reason that the data in the volumes of its container is not backed up, so it did not come back with the
site, and the notice that sites are back ends with the same sentence. `copyAt` and `bytes` are those of the backup
of the row, of the copy of the plan, or else of the newest backup of the site. One notice stands above the
list, the first of these that applies: a task goes on (its link opens the task), a site failed, a site can come
back, the copies do not open (with `keel backup fetch`), sites are back. The buttons of the second and third
run the action `rebuild` of the list (when the free space of the disk cannot be read, the notice of the
plan leaves it out), which is `hosting.backup.rebuild` with the confirmation of
`hosting.backup.rebuild.preview`. A row that is back in part also has `again`, the same function and
confirmation with the `site` of the row, and `accept`, `hosting.backup.rebuild.accept`.

`hosting.backup.rebuild.preview`, for administrators, says what a press creates and brings back, the dates of
the copies, which sites come back in part and which do not and why, naming two sites and counting the rest,
in at most six lines. While a site is back in part it offers the parameter `partial` as a mark, with what a
press with it does. It is refused with `hosting.backup.rebuild.error.none` when there is nothing to take.

Both functions take an optional `site`. With it a press takes the row of this site alone, also one that is back
in part and without `partial`; the sites that are not taken keep their databases held, as in any other press.
The confirmation names the site, the date of its copy and the databases that are replaced, or is a refusal with
the reason when the plan bars the site. A site without a row is `hosting.backup.rebuild.error.gone`, one that is
already back `hosting.backup.rebuild.error.none`.

**Back from the storage.** A restore and a download look for the archive on this server first. When it is
not there, they take the copy of this backup in the state `stored`, also when the row still says `local`,
because the file can be gone before the row changes. Only a file that was not found is missing; one that
cannot be looked at for another reason counts as there, and the agent or the download says what is wrong
with it. When there is no such copy either, or its storage was disconnected, `hosting.backup.preview`,
`.restore` and `.download` refuse at once with `hosting.backup.error.not_here`, and no task is made.
`Copies` does not look at rights, so it is asked only after the kernel has checked who owns the backup.
The preview says where the copy is taken from, and its size when that is the storage.

The task of a restore does everything first that can fail without the archive: the site, its user and the
parts that are turned off. The copy needs the digest in the row, since the agent takes an archive from
outside only with it; a row without it is refused with `hosting.backup.error.untagged` before anything is
fetched, and such a backup can still be downloaded. The tag goes along when the row has one. The panel
cannot check it, only the agent can, and it does so once the archive is here. So a copy from before the
panel was moved to this server, or signed with an earlier key of the agent, is restored too, and the
journal of the task says that another server made it. It still goes only into the site of its row.
`Copies::fetch` writes
a file in the root `transfer` of the agent, at the path `HostingTransfer` of `hosting-users` gives out of
`hosting.transfer_dir`. The file has the form of an archive, `keel-panel-<id>.tar.zst`, with a new id for
every attempt, so an attempt never meets the file of the one before. The row of the backup, the site, its
lists and the paused parts are read again after that, because the download can take hours: when the
backup was deleted meanwhile, the restore ends and nothing of the site has changed. The file goes as soon
as the agent has unpacked it, and after every refusal, every error, a cancelled task and a stop of the
panel as well. What a crash leaves there goes at the next start, like the dumps: only files of exactly
this form with an id from before the start, so the `keel-panel-upload-*` of the file manager stay.

The journal of the task has a line before the copy is fetched and one after it, and no steps in between,
since `fetch` does not report any. When the storage fails, the task names the reason only if an
administrator started the restore. In a task of anyone else the error is
`hosting.backup.error.unfetched`, without the name of the storage, its address or the reason, also when
an administrator opens that task; the reason is in the log of the panel, `journalctl -u keel`, beside the
id of the backup. A download tells the same to the same people. Only too little room on this server,
`backup.copy.error.space`, reaches everyone as it is, since it says nothing about the storage and trying
again does not help. A download gives the stream of `Copies::open` with its size.

At most one copy comes back at a time, because the free space is counted for one. No lock of its own is
needed for that: making a backup and restoring one are tasks of the one class `hosting.backup`, and only
one task of a class runs at a time. So a long fetch also holds back the backups of the other sites. A
download writes nothing to the disk and does not count.

**Deleting.** `hosting.backup.delete` removes the archive on the server and cancels a copy that has not
arrived; a backup whose copy arrived stays in the list with `local` false. With `everywhere` the copy in
the storage and the row go as well. When a site or an account is deleted, its archives and rows go, and
the copies that arrived stay in the storage for 30 days without their account. When a storage is
disconnected, the rule and the exceptions that named it lose it in the same transaction: no copies are
sent from then on, and 0 copies on the server become 1. The hourly job does the same when it finds the
name of a storage that is not there any more. A backup that was not queued yet when the plan of its site
stopped sending is not sent.

Without `everywhere` a backup that is only in the storage is refused with
`hosting.backup.error.only_there`, and nothing of the whole call is deleted.
`hosting.backup.delete.preview` takes the same `ids` and answers how many of them are only on this
server, how many only in the storage and how many in both, with `everywhere` as the option of the
question. An administrator reads in every line the names of the storages of the copies it counts. When
all of them are only in the storage, the option is `always`. When none of them is there, there is no
option. The action `delete` of the list asks it.

**The state of every site.** `hosting.backup.overview` has a row for every site the caller may see,
also for one that was never backed up. The sites come from `Sites::standing_in` of `hosting-web`, which
takes the account scope of the call, and the backups and the exceptions are read in the same scope. The
number of queries does not depend on the number of sites. `state` is the first of these that holds:

| `state` | When |
|---|---|
| `lost` | the site waits for its restore and there is nothing to restore it from |
| `absent` | the site waits for its restore |
| `failed` | the last attempt ended with an error |
| `unsent` | the plan names a storage, which was to get the newest ready backup, but the copy is in `error` or could not be handed over |
| `waiting` | the plan names a storage, and the copy of the newest ready backup is queued after an error, or its storage does not work |
| `running` | the last attempt is being made |
| `sending` | the copy of the newest ready backup is being sent, or is queued without an error for a storage that works |
| `incomplete` | files of another user of the system or links among the letters did not get into the newest ready backup, or the site forwards to an application and would otherwise be `ok` |
| `off` | nothing backs the site up |
| `first` | the rule or an exception backs the site up, and it has no ready backup yet |
| `ok` | the rule or an exception backs the site up, and it has a ready backup |

No backup takes the data in the volumes of a container, so a site that forwards to one is never `ok`,
whatever its backups hold ([15-containers.md](15-containers.md)). Its `reason` says so in every state
that has no other reason, except `lost` and `absent`, and `hosting.backup.site.list` warns of it above
the backups of the site. The sites that forward are asked of `Sites::forwarding` in one query. A
database row and the list by date say nothing of it.

`lastAt`, `places` and `size` are those of the newest ready backup, one that is whole on the server or
in the storage, and `copies` counts the ready ones, so a backup that lies nowhere is not counted. The
rows come in the order of the table, only with `off` at the end, and then by domain. The filter of
`state` takes `attention`, which is `lost`, `absent`, `failed`, `unsent`, `waiting` and `incomplete`, `off`,
any other state and `all`. While sites wait, an administrator gets a warning that opens
`hosting.backup.rebuild.list` as long as a restore is under way or could bring a site back, and reads in
`reason` why a site does not come back; the footer counts the sites that wait and those with nothing to
restore from. When that warning does not apply and sites are back in part, an administrator gets one that says
how many and opens the same list.
The footer counts all sites the caller sees, whatever the filter: in order are `ok`, `running` and
`sending`, and the sites in `first` are named apart when there are any. While the rule is off or
missing and a site without an exception is `off`, an administrator gets a warning that opens
`hosting.backup.rule.edit`.

An administrator also has a row for every database of another server that has a copy, or that the rule of
its server lists by name. Its `kind` is `database`, its icon `database`, and it stands by the same states,
with the rule of its server in place of the rule of all sites; a copy being made is `running`. The server
is not asked, so a database the rule takes with all the others has a row from its first attempt on.
`domain` holds its name, with the name of the server in brackets when another database of the list has the
same name. A database of a server the panel no longer has is always named with that server and the word
"removed", or with "server removed" when the name is not known. Such a row carries `server` and `database`,
and `copyable` while the panel still has the server. With databases in the list the footer counts sites and databases apart. Nobody else gets these
rows, and the answer and the queries of everybody else do not change.

A copy that waits because its storage is down or full has no error of its own, so an administrator reads
that the storage of that name is not available or is full. The state of the storage comes with its name
from `choices`.

A backup that no storage was ever to get is neither `unsent` nor `waiting`. When the plan of a site names
no storage, none of its backups is, whatever became of their copies. The list follows the same rule.

`hosting.backup.list` and `hosting.backup.site.list` have these fields in every row, made by the same
code:

| Field | What it says |
|---|---|
| `places` | where the backup lies |
| `sending` | `queued`, `sending`, `waiting`, `failed`, or nothing when it arrived or is sent nowhere |
| `stage` | the row in one word: `pending`, `failed`, `unsent`, `waiting`, `sending`, `incomplete` or `ready` |
| `reason` | why it is `failed`, `unsent`, `waiting` or `incomplete` |
| `sendable` | whether `hosting.backup.send` would take it: whole on this server, not arrived, its archive not found to be gone, and either queued already or of a site whose plan names a storage |
| `available` | whether there is an archive to take: on this server and not found to be gone, or arrived in a storage; never for a `pending` or `failed` row |

The real reason, the names of the storages and the field `error` are for administrators. Everybody else
reads a general sentence and "Storage", since a reason can name a path of the server or a bucket. Three
reasons everybody reads in full, since the customer can put them right and they name nothing outside the
site: `hosting.backup.error.no_root`, `hosting.backup.error.strangers` and that of an `incomplete` row,
which has the number of the files and the first of them. The question before a restore of an incomplete
backup says so too.

`hosting.backup.list` is every backup by date and reads no scope. `hosting.backup.site.list` is the
backups of one site and is refused without `site` in its `scope`. Its answer has a `heading` with the
domain, and a warning above the list when a copy of the site is `waiting` or `failed`, so that the
backup is only on the server. The warning counts all backups of the site, not those of the page, and
gives the reason of the newest `failed` one, or else of the newest `waiting` one. For a `failed` one an
administrator also reads how to send it by hand. A copy that failed because the archive is gone from the
server is `unsent`, but the warning leaves it out, since there is nothing left to send, and everybody
else reads a sentence of its own. `unsent` of the row keeps the key `backup.copy.error.missing` when the
archive was gone before the copy was queued. For a site that forwards, the warning about copies left on
the server ends by saying that the data in the volumes of the container is not backed up, and without
such a warning the list has one that says only that.

**The screens of the copies.** The entry of the copies in the menu opens `hosting.backup.overview`.
A row of it names the site, a link to `hosting.backup.site.list` with `scope.site`, then `state`,
`reason`, `lastAt`, `places`, `copies` and `size`; the icon comes from `icon` of the row. The filter of
the state is pinned and offers `attention` and `off`. The toolbar makes a backup and opens the list by
date, and the menu of a row opens the list of the site and the form of a backup filled with it. A
caller whose list would be empty, with no site and no database, gets a notice instead of the table, which
opens `hosting.site.create` when the caller may. Both lists show `stage` as their only column of the
state, with `places` and `reason`, and take no filter by it; the sites in trouble are found with the filter of the overview. The
list by date names the site in every row; the list of a site has no column for it and begins with
`createdAt`. They have the same actions. A row that is not `available` offers neither a download nor a
restore, and "Send to the storage" stands for a row that is `sendable`, for an administrator alone.
Before a restore or a deletion every chosen backup is named by its site and the time it was made. The
overview and both lists are read again after `backup.copy.settled`, which says that the sending of a
copy ended, well or not. A row of a database links to `hosting.backup.database.list` with `scope.server`
and `scope.database`, and its menu opens that list and starts a copy of the database through
`hosting.backup.database.run`.

**A site in the form of a backup.** A form asks `hosting.backup.sites` for the site it already holds
by searching for its id. A search that is an id, and `values`, answer with those of the named sites
that the caller sees.

**Sending by hand.** `hosting.backup.send` is for administrators. It takes backups that are whole on this
server and have not arrived:

| The copy | What happens |
|---|---|
| queued or being sent | `Copies::hurry`: a queued one is tried at once, also when its storage does not work |
| in `error` | it is queued again through `Copies::queue` and then tried at once in the same way |
| none | the storage is written in the row, and `hosting.backup.tend` runs as a task to queue it, since only the agent can vouch for the archive |

In the last two cases the storage is the one the plan of the site names now; without one the call is
refused with `hosting.backup.error.plan_without_storage`. What is stored already or is not on this
server is passed over, and when nothing is left the answer is `hosting.backup.error.nothing_to_send`.
`sent` in the answer counts the copies this call queued or hurried. One that is being sent already is
not counted, so the number may be 0.

A copy that arrives is counted like any other, and the usual pass follows. `keep_remote` of the row stays
as it is, but when the backup sent by hand is the newest one in the storage, its number comes into force,
and the older copies over it are deleted. So the call first counts as if all it takes and all copies
of the site that are queued or being sent had arrived, with the function that counts for the pass. When
that would delete a copy of the last two cases at once, the whole call is refused with
`hosting.backup.error.surplus`, and nothing is sent. The refusal names the site and the number that is in
force in this count: that of the plan or that of the newest copy, whichever is larger. A copy that is queued already is never refused, because it goes without the call as
well.

**Running a rule now.** `hosting.backup.rules.run` is for administrators and takes `ids` of the list of
rules: `sites` is every site without an exception, any other id is the site of that exception, also in
the mode `off` or while the rule is off. An unknown id refuses the whole call. A site whose backup is
already waiting in the queue or being made is left out, and so is a site with databases while they are
turned off. The tasks are the same `hosting.backup.run` that the hourly job starts, and they are written
in the transaction of the call. The rows of the rules are locked, so two calls at once do not take a site
twice, with two exceptions: while the rule was never saved there is no row to lock, and a task of the
hourly job can start next to the call. Then a site may be backed up once more than needed, which changes
neither the schedule nor the number of copies that are kept. `started` is how many began, and `next_at`
stays as it is. When none began, `notices` says so in the language of the caller. The list of the rules
offers it as "Back up now": over the exceptions that are chosen, and
in the menu of the row of the rule, which cannot be chosen. Both ask first.

**The rules as a list.** `hosting.backup.rules` shows an administrator the rule in the first row, with
the id `sites` and the number of sites without an exception, also when the rule is off or was never
saved, and then every exception by domain. The numbers and the storage of an exception are those of
`Plan::of`, so what it takes from the rule is shown with the value of the rule. A row of an exception in
the mode `off` has no numbers, and `nextAt` is empty for everything that is off. The search looks at the
name of the row. The screen shows
`scope`, `when`, `keeps` and `nextAt`, the first three worded by the server: how many sites the rule
covers or that it is turned off, or that a site has settings of its own or is not backed up; the time in
words (`Pace` of `cron`); how many copies stay where. The row of the rule cannot be selected, and its
own action opens `hosting.backup.rule.edit`. Above the rows stands a line saying that a new site comes
under the rule at once, or, while the rule is off, the warning that opens it.

After the exceptions stands a row for every PostgreSQL server of the network, by name, with the `kind`
`server` and the id of the server, also while its rule was never saved. `scope` says that it is turned
off, that all databases are taken or how many are listed, or else why the last hourly pass got no list.
The server is not asked. The row cannot be selected. Its link and its menu open
`hosting.backup.database.rule.edit`, and its menu starts the rule through
`hosting.backup.database.rule.run`; a rule of its own and the deletion do not apply to it.

**The screens.** The forms of the rule and of a schedule take the time from lists (`Timing` of `cron`);
a call that gives only `schedule` works too. An optional number of these forms has no switch for
unlimited. The mode `off` hides when the site is backed up and where its copies stay; what is hidden is
not sent, so the row keeps it. In `hosting.backup.schedule.list` a row in the mode `off` says that the
site is not backed up in place of its time, and its `nextAt` is empty. A new exception is filled from
`hosting.backup.schedule.fresh`: for an administrator with what the rule of all sites does, for
everybody else with every night and nothing about the rule. `.get` shows an administrator what acts for
the site, not the empty places of the row; the number on the server is the recorded one, that of the row
or else `keep`, also when it is 0 and a backup would keep more. A rule without a storage opens with 14
copies to keep there. A schedule may leave the time out in the mode `off`: a new one keeps the time of
every night, an old one keeps its own. The administrator sees `mode` and the three fields of the rule,
everybody else `keep`; an `.edit` that leaves `keep` out keeps the number the client
set. In the menu the section of backups holds the copies, and for an administrator the rules and the
storages, for everybody else the schedules.

**Whose fields these are.** The rule (`hosting.backup.rule.get` and `hosting.backup.rule.edit`) and, in
`hosting.backup.schedule.create` and `.edit`, the fields `mode`, `keepLocal`, `keepRemote` and `storage`
belong to the administrator. A call of anybody else that gives one of them a value is refused, and no
answer to anybody else carries `keepLocal`, `keepRemote` or `storage` of a schedule; `mode` is shown, so
that a client sees that a site is not backed up. In `.edit` a field that is left out stays as it is, so
`null` is refused as well; only `mode` knows no `null` and takes it as left out. `keepLocal` and
`keepRemote` given as `null` are empty again, while `storage` given as `null` means "on the server only"
and needs no `keepRemote`; a `storage` that is left out changes nothing in `.edit` and leaves the rule
of all sites in force in `.create`. A `.create`, and an `.edit` of a row without its own, that send the
storage and number the rule of all sites acts with keep neither, so the site follows the rule; a
`keepLocal` equal to `keep` is not kept in the same way. In `.create` any other `null` is the same as a
field that is left out, for everybody. A client changes the time and `keep` of its own schedule and
leaves the other fields as they are. It can neither change a row in the mode `off` nor delete a row in
which the administrator set something.

**Databases on other PostgreSQL servers.** A server connected over the network belongs to no site, so
the panel copies its databases one by one, without the agent. `RemotePostgres` of `keel_hosting_db::api`
gives the servers, their databases with those the panel does not know, and the means to connect; the
server of this machine and the clusters reached through the agent are not among them. It also tells
which of some databases the panel still has, from its own table alone, and the names of all databases on
a server, also of those that take no connections. Every function is for administrators.

| Function | What it does |
|---|---|
| `hosting.backup.database.list` | the copies by date, with the places, the state and the reason of the rows of sites. `scope.server` and `scope.database` narrow it, and with a database the answer has a `heading` with its name. Its button that makes a copy takes both from the scope, so it works only in the narrowed list |
| `hosting.backup.database.run` | takes `server` and `databases`, or one `database`, starts one task for each database that is not being copied already and answers their number in `started` |
| `hosting.backup.database.delete`, `.delete.preview` | as for sites: a stored copy leaves the server and stays in the storage, `everywhere` removes both |
| `hosting.backup.database.download` | the dump from this server, or from the storage when it is only there |
| `hosting.backup.database.restore`, `.restore.preview` | puts a copy into a new database beside the present one and answers the task; the preview says what will be made and asks the server first |
| `hosting.backup.database.rule.get`, `.rule.edit` | the rule of one `server`: which databases, when, how many copies and where. Neither asks the server which databases it has |
| `hosting.backup.database.rule.form` | what the form of the rule opens with: the answer of `.rule.get`, save for the copies on the server and the storage of an unsaved rule, `notes` for the section of the databases, `keepingNotes` for the section of where and how many, and `storageHint`, the text under the storage or `null` |
| `hosting.backup.database.rule.recompute` | takes the `values` of the form while it is filled and answers `keepingNotes` and `storageHint` in `values`. It changes nothing |
| `hosting.backup.database.rule.options` | the databases of the form, with `scope.server`: the name, and as `hint` the size, the owner and whether the login of the panel cannot read it. A listed database the server no longer has says so |
| `hosting.backup.database.rule.run` | starts the copies of the rule now, also while it is off, and answers their number in `started` |
| `hosting.backup.database.check` | which databases of a `server` the login of the panel reads whole, what the others lack and the commands that give it |

The internal task `hosting.backup.database.take` runs one at a time for a server. It first asks whether
the login of the panel can read the database whole. If not, nothing is dumped, and the row says what is
closed: a copy without a part of the data never counts as made. Large objects of other owners only add a
line to the journal. The dump is written to `/var/lib/keel/backups/databases/<row id>.part`. When it is
whole, counted and on the disk, it gets the name `<row id>.dump`, never over another file, and only then
the row becomes `active`. The directory belongs to `keel` with mode `0700`; a directory of another user,
or a link in its place, is refused. The other databases of the same call go on after a refusal.

The row in `hosting_backup_database` keeps the names of the server and the database, the owner, the
version of PostgreSQL, the size and the SHA-256 that `DbDumps` counted. The copy goes to the storage
with the source `hosting.backup.database`, and its `details` say the same, so that it can be told
without the panel. The password of the server is in none of them. Sending and counting are those of the
sites, apart for every database of a server. A database is the row the panel has for it, not its name:
one that was deleted and made again under the same name counts anew, and its copies do not push out the
earlier ones. Copies of a database the panel does not know are counted by its name. While a server has no
rule, or its rule is off, a copy stays on this server and at least 7 are kept.

The internal task `hosting.backup.database.restore.apply` returns a copy, one at a time for a server and in
a queue of its own, so that a return does not wait for a night of copies. It never writes into the database
the copy was made of. It makes a new one, `<name>_restored_<date of the copy>`, and `_2` to `_99` after it
when the name of the database or of its owner role is taken on the server or belongs to another unfinished
return. The work on the server is that of `DbReturns`; the module chooses the copy, the name and what is
told. The question before asks the server for 4 seconds at most and is not shown when it does not answer,
when the server is older than the one the copy was made on, or when the login of the panel may not make
databases and logins. The free space of the other server cannot be asked, so the question gives the size of
the database and says that nobody checked the space. That size and the locale come from the `shape` of the
row, which the copy saves. For a copy made without one, or with one that cannot be read, `DbReturns` takes
the locale of the present database, and the locale of the server when that one is gone.

The file is a second name of the dump, `<id of the return>.part`, or the copy fetched from the storage under
the same name. A copy that is deleted meanwhile therefore does not vanish under `pg_restore`, and a file
that stays after a crash is removed by the pass over the `.part` files. The row of the return in
`hosting_backup_return` is written before anything changes on the server:

| `state` | Meaning |
|---|---|
| `running` | the task works on it |
| `waiting` | the database stands with its schemas and waits for extensions only the administrator of the server can create; `commands` holds them. The same button on the same copy goes on with it. The row stays `waiting` until the file is ready, so a storage that fails, a cancelled download or a restart meanwhile does not cost the extensions. It becomes `waiting` again when the file is not the one that was made or the server does not let the temporary login in, since the copy has written nothing by then |
| `done` | the copy is back. `commands` holds what gives the former owner its rights and what ends the sessions of the new database, `left_out` what did not come back, `login_left` a temporary login that stayed. Without `commands` the answer of the server was lost, and the rights are checked by hand |
| `error` | the copy did not come back. `cleared` says that nothing of it is left on the server, `remains` what is |

The list of copies shows one return of its `scope.server`, and of `scope.database` when it is named, as its
`notice`: a waiting one before any other, then the newest. One that runs or waits is shown always, one that
ended for 7 days. Without `scope.server` only a waiting return is shown, since the error of its task sends the
administrator to the commands above the list. When the database is whole and only the temporary login could not
be removed, the notice says that and not that the copy did not come back; the column `whole` keeps the answer
of `DbReturns` for it.

A server that is busy with another change is asked again after 1, 5 and 15 minutes with the same id, since
the database may be whole already and only lack its last step. After any other error, and when the task is
stopped, the task clears at once. What an interruption leaves is cleared as follows. The panel drops only an
unfinished database, only through `DbReturns::withdraw`, which looks for the mark of this very return, and
never one the panel has given to a client:

| Cut off | What stays | Who clears it |
|---|---|---|
| before the row | nothing | nobody has to |
| after the row, before the database | the row | the start makes it an `error`, the hourly pass finds nothing on the server and sets `cleared` |
| a role without a database, a database half full, a `pg_restore` still at work | all of it carries the mark | the task at once; after a crash the start makes the row an `error` and the hourly pass withdraws it. The temporary login expires by itself |
| `pg_restore` has ended, the last step has not | a whole database with its mark, closed to all | withdrawn as an unfinished one |
| the database is ready, the outcome was not written | a whole database with the mark of a finished return | nobody drops it: the row becomes `done` without `commands` |
| waiting for extensions | an empty database without a login | the button goes on with it; after 7 days the hourly pass makes it an `error` and withdraws it |

When somebody else made a database of that name, it is not taken for the outcome of the return, whatever the
error was: only the mark of this very return makes the row `done`. The start never asks a server. The
hourly pass takes at most 10 uncleared rows, and a server that fails does not keep it from the others. It
forgets what is `done` or cleared after 30 days, and what could not be cleared in that time with a
warning in the journal that names the database. The rows go with their server, in the transaction that
deletes or forgets it, and the journal names the databases of the returns that were not over; a task that
is still at work then clears by itself.

While a database is being put back, waits or is not cleared, it cannot be given to a client: a `within` hook
on `hosting.database.adopt` refuses the whole call with `hosting.backup.database.error.unfinished`, which
names such databases, and one on `hosting.database.create` refuses such a name on that server in the same
way, so no row of a client appears for it. For as long no path starts a copy of it either. Once it is whole, a rule that takes
all databases takes it too: an application is about to move to it, and leaving it out silently would be
worse. The notice says so. The new database gets no row in `hosting_database`, also when the former one
belongs to a client: it takes nothing from the limits of the client and stands among the databases
without an owner, from where the administrator gives it away in the usual way, which counts the limits.

The rule of a server is a row of `hosting_backup_rule` with the scope `databases`, at most one for a server.
Its fields are those of the rule of all sites and two more: `which` is `all`, every database and the later
ones too, or `chosen`, and `databases` lists the chosen ones as `{ database, copy }`, of which those with
`copy` are kept. A call without `databases` keeps the saved list, which is what the form sends while it
takes all. Until the rule is saved, `.rule.get` shows a rule that is off: every day at 01:00, all databases,
3 copies on the server and 30 in a storage. While a storage that works has a password, `.rule.form` opens an
unsaved rule with 1 copy on the server instead and with the first such storage by name chosen; `keepLocal`
of `.rule.edit` is required, so a call has no default of its own. A rule that is on, chooses and has no
database is refused on `databases`. The names are not compared with the server, which may be away while the
rule is saved.

The form of the rule has the sections of the rule of all sites, after one that says which databases.
`.rule.form`, `.rule.options` and `.rule.recompute` share one look at a server: it is kept for 10 seconds, a second caller
waits for the first instead of asking again, and it ends after 8 seconds. When the login of the panel
cannot read every database, `notes` holds the commands of `.check` that give reading only in one warning
and those that give more than reading in another, which says so. A further warning names the databases
with large objects for which there is no command. When the server does not answer in time, a warning says
that the list cannot be shown; when it cannot be asked for another reason, the warning gives that reason,
in the words `.check` has for a database. The options are then the saved names, and saving keeps them.
One more warning names the closed databases that have neither a command nor the warning about large objects,
and another the databases whose rights were not checked: each 10 names at most and the number of the rest.

What depends on the fields of where and how many stands beside them and follows what is chosen in the form:
`which`, `databases`, `keepLocal` and `storage` ask `.rule.recompute`, which counts as `.rule.form` does.
While the chosen storage has no password, `storageHint` says so under its field, in place of the usual hint.
`keepingNotes` gives the size of the databases the form takes, of those that told it, and the free space of
the disk that holds the copies. It is a warning with its own text when that size times the copies kept on the
server, counted as at least one since a copy is made here before it is sent, and the 1 GiB a copy has to leave
free do not fit into the free space and what the finished copies of this server already take there. The free
space it names is that of the disk alone. With a chosen storage that warning says that up to two copies of
each database wait here while the storage does not answer, and, with 0 copies on the server, that none stays
there. The note is left out when no database the form takes told its size, the number of copies on the server
is empty or out of range, or the free space cannot be asked. Values that are not filled in yet are no error; a
server the panel does not have is refused as by `.rule.options`.

The hourly job runs `hosting.backup.database.due` after the rules of sites. It moves `next_at` of all rules
that came due in a transaction of its own, before it asks any server, so a panel that stops in between
leaves the turn out and does not take it twice. Then it asks the servers side by side, outside of a
transaction and for 15 seconds at most, which databases they have. With `all` it starts a task for each
of them but the reserved ones and those that take no connections, so a new database needs no change of
the rule. For copies the database the panel connects to the server through is not reserved: only
`postgres`, `template0`, `template1`, `keel` and the database of the panel itself are left out, and the
products that create and delete databases go on treating it as before. A database that already waits or
is being copied is left out. A name that the server does not
have still gets its task, and the row of that copy says that there is no such database; the earlier
copies stay, and the others go on.

A server that does not answer is not a server without databases. Nothing is started, the rule keeps the
reason and the time (`error` and `errorAt` of `.rule.get`), comes due again at the next full hour, and
the problem `hosting.backup.database.problem.unreached` is raised. The first pass the server answers
clears the reason and closes the problem; so does turning the rule off, at the next hourly pass. A rule
that is saved while it has a reason keeps the attempt of the next hour. A list without a database to copy
is an answer: the catalogue of PostgreSQL shows every database to every login, also one it may not
connect to, so a lost right does not make the list shorter.

`.rule.run` is a write and stands in the audit. It asks the server in a `before` hook, so no transaction is
open meanwhile, and waits four seconds of the five a hook may take. A server that is silent for longer is
refused with `hosting.backup.database.rule.error.slow`; other errors of the server go to the caller as
they are. The call changes neither `next_at` nor the reason. A rule that was never saved acts as it is
shown, with all databases.

The tasks of a server are queued under the lock of the row of its rule, and a database that waits in the
queue or has a row `running` is left out, so two calls at once, or a call and the hourly job, as a rule
do not take a database twice. Two gaps are left: a server whose rule was never saved has no row to lock,
and between the moment a task leaves the queue and the moment it writes its row, some milliseconds, it
is seen in neither place. Then one copy more than needed is made.

New numbers of a rule act from the next copy or the next hourly pass. The rule goes with its server, in
the transaction that deletes or forgets it, and the hourly job removes a rule whose server is gone all
the same; the copies stay, and those that had not been queued for the storage are not sent any more. When
a storage is disconnected, the rule lets go of it as the rule of all sites does, and the question before
that names the server.

`.check` opens at most four connections at once and ends after 20 seconds. Every database has a `state`:

| `state` | Meaning |
|---|---|
| `readable` | nothing a dump needs is closed to the login. Large objects of other owners can still be named in `lacks`: only `pg_dump` finds out whether it reads them |
| `closed` | a copy would be refused; `lacks` names what is closed, with `count` and the first names |
| `unchecked` | the database was not reached in time or answered with an error, which `reason` tells |

`commands` holds the commands of `Readable::remedies`, one that several databases need only once, with
the `databases` it helps. `beyondReading` marks those that give more than reading: `BYPASSRLS` and the
membership in the owner of large objects. A lack with `byHand` has no command. Nothing is run on the
server.

At the start and every hour a row still `running` without a live task becomes an error, and a `.part`
without a live task is removed. This pass never removes a `.dump`, whatever its row says and also
without a row: after the panel came back from an older copy of itself, such files can be the only
copies. The deletion of a copy by an administrator removes both names. At the start the journal names
the number of dumps without a row and the directory, and the administrator deletes them by hand.

A copy outlives its server, which it names by itself, and then stays without a term. It gets one only
when its database is gone for certain: the panel still has the server, has no row of the database in any
state, and the server, asked by the hourly pass, has no database of that name. Then what arrived in the
storage stays there for 30 more days, what had not arrived is no longer sent, and the file on this
server stays. While the name is on the server, because the database was released, could not be dropped
or was made again, the copies stay without a term until an administrator deletes them. When a server
does not answer, nothing changes for its copies, and the pass asks again an hour later. The pass reads
the rows of the databases before those of the servers, so a server that is forgotten together with its
databases in between gives no term, and it reads both again under the locks of the copies before it
writes. The deletion of an account only takes the account out of the rows.

The locks are taken in one order: the rows of `hosting_backup_rebuild`, the rows of `hosting_backup`
by id, the rows of `hosting_backup_database` by id, the storages by id, the rows of `backup_copy`, the
rule, the exceptions by id. The deletion of an account takes the first three before it changes anything
else.

A server block override is a list of lines of a grammar checked on save and again at every render:
listed directives that name no file, socket or host name, `location` and `if` blocks two deep, comments, quotes only at the start of a word, no escape
nginx would read as a terminator or turn into a control character, no space around a line other than
the ones nginx skips and no `..`; a pool override takes process-manager settings and
`php_value`, `php_flag`, `php_admin_value` and `php_admin_flag` without extension loading.
Refused lines answer `hosting.site.config.error.directive`, `.setting` or `.block` with the line.

An edit changes what it names. In `hosting.site.edit`, `hosting.site.config.set`,
`hosting.mail.mailbox.edit` and `hosting.ftp.edit` a field that is left out keeps its value, and only
the aliases a call names are checked against those of others. An empty value is a value: `[]` clears
the aliases of a site and the aliases and forwards of a mailbox, an empty text clears an override, an
empty `directory` of an FTP login is the document root of its site, and `php` sent as `null` turns PHP
off. `hosting.site.config.set` answers the fields the call named and no other; what is saved is read
with `hosting.site.config.get`.

### The keys that sign the mail

The signer of the mail of local programs ([09-operations.md](09-operations.md)) reads two things in
`/var/lib/keel-panel-dkim`: the private keys, `<domain>_<selector>.key`, and the table `signers`, which
says which user may sign for which domain, and the file `limits`, how many recipients an hour a mailbox
has. All are written by the operations that `hosting-mail` contributes under the class `mail_signing` of
`panel`. The class has no keys of its own and the
operations take no path: the directory, the files and the sealing key are fixed in the agent.
`AgentScope::system_root()` names the root they lie under, `/` on a server and a directory in a test.
What the panel does with them is told [below](#what-the-panel-signs).

| Operation | Takes | Answers |
|---|---|---|
| `hosting.mail.key.make` | `domain`, `selector` | `publicKey`, the value of `p=` in the record, and `sealed`. The agent generates an RSA key of 2048 bits in its own process. When the key is there already, the same one is told again |
| `hosting.mail.key.place` | `domain`, `selector`, `sealed` | `publicKey`. Writes the key out of its sealed copy after a restore; another key under that name is replaced |
| `hosting.mail.key.remove` | `domain`, `selector` | `removed`, `false` when it was not there |
| `hosting.mail.sign.set` | `signers`, the whole table as a list of `domain`, `selector`, `uids`, and `hourlyLimit`, 1 to 100 000 | `skipped`, the `domain` and `selector` of the entries left out because their key is not there, and `doubt` |
| `hosting.mail.sign.state` | nothing | `running` and `listening`, whether the unit of the signer is active and its socket takes a connection; `hostname`, the `myhostname` of postfix; `keys`, each with its `publicKey` or `null` for a file that is no key or was not read, which the journal names; `limited`, the mailboxes that reached their limit in the last hour, each with the time; and `doubt` |
| `hosting.mail.queue.retry` | nothing | `retried`. Waits up to 10 seconds until dovecot takes letters and has postfix try its queue again, `false` when dovecot did not come back |

**What the agent checks itself.** A domain is two or more labels of lowercase letters, digits and inner
hyphens, at most 253 bytes, and so is the name of the record made from it. A selector is one such label
of at most 32 bytes. A user of the table is root or has a number from 1000 on, 65534 and 65535 aside, so
neither `www-data` nor `keel` can be given a domain. The table names a domain once and a user once per
domain. Anything else is `host.error.args`. The refusal repeats no domain, selector or sealed key of the
call.

**Bounds.** The directory holds at most 6 000 keys: `make` and `place` of a new name past that are
`host.error.unsupported`, while a key that is there is still told, replaced and removed. So a panel that
was taken over cannot fill the disk with keys, and the answer of `sign.state`, at most 676 bytes per key,
stays under the 4 MiB the panel takes from a node. A table has at most 6 000 domains, 1 000 users per
domain and 100 000 rows, which leaves every domain that can have a key about 16 users of its account; the
request with it is one line of at most 1 MiB, as any other.

**The private key stays with the agent.** It is in no answer, no journal line and no error. `sealed` is
the key under ChaCha20-Poly1305 with a random nonce, bound to its domain and selector as additional
data. The sealing key is `/etc/keel/mail-keys.key`, which the panel cannot read, so the panel can keep
`sealed` in its database and its backups and never open it. The agent takes the sealing key only from a
plain file of root with no rights for others. A copy that is damaged, sealed for another name or sealed
on a server with another key is refused with `host.error.policy`, and nothing is written.

**Files.** The directory is opened once without following a link and has to be root's and closed to
writers. A file is written beside its target with `O_EXCL` and `O_NOFOLLOW`, gets the group of the
directory, `keel-mail-filter`, and `0640`, and is renamed over the target. So the signer never sees half
a table, a link in the place of a file is not followed, and a write that was cut off leaves one file
`.new`, which only root and the signer can read and the next write removes. A link or a file that is no
key in the place of a key fails `make`, which never replaces what it cannot read, while `place` and
`remove` take it away. A file that is right already is not written again. The four operations that
change something hold the lock of the host, so they run one after another and never meet in the
directory, and a table is never written while an account is made or removed: the number of a user who is
gone goes to the next one. A key is generated under the lock as well, but the job asks for one key at a
time, so other operations get their turn in between. The panel waits for this lock while it holds its own
lock of the signing, never the other way round, and no operation of the agent waits for the panel, so the
two cannot block each other. The deletion of a user has the table written first, with no transaction open,
and sends `host.user.delete` after that.

**The mailboxes.** For every domain whose key is there the agent adds a row `box:<domain>` to the table, by
which the signer signs the letters of mail programs ([09-operations.md](09-operations.md)). Whether a
mailbox may use the domain is not in this table: the map `keel-panel-senders` says so. `limits` is written
with every table and also when the table stays empty because of a doubt. What the signer says about
`limited` is the word of a process without rights: the agent follows no link, reads at most 1 MiB, takes
only lines of a time and an address, of the last hour and at most 1 000, and the panel shows only the
mailboxes it has.

**The queue.** A letter that comes in the second in which dovecot is reloaded is put off by postfix for
about five minutes. So after each reload the panel asks for `hosting.mail.queue.retry`, in the background,
and several reloads in a row share one call. Postfix then tries every letter that waits, so there is at most
one call a minute, and a reload within that minute gets its call at the end of it. The call holds no lock of the host, because it waits. It lies under
the class `mail_signing`, since an update does not add classes to the `agent.yaml` of a server that is set
up, and it takes nothing and can only hurry the letters that wait.

**No table is better than an old one.** An old table may name a user who is gone and whose number the next
user of another account gets. So when a new table is refused, or the directory takes no new file because
the disk is full, `hosting.mail.sign.set` empties the table that is there, in place, which needs no space,
and answers the error: no letter is signed until a table is written. The file is not deleted, because
rspamd keeps in memory a map whose file is gone. When it cannot be emptied either, as on a disk that was
made read-only, the error says that the old table stays in force.

**A number that is given again.** The table holds numbers of users, and the lowest free one goes to the
next account. The panel takes a closed user out of the table before it asks for the removal of the
account, but a table can still name a number nobody has, after a `userdel` by hand for instance. So
`hosting-mail` contributes an `AgentLeaving` ([above](#leaving-accounts)): before an account is removed and
before a new one is made, the agent takes the rows of its uid out of the table and leaves the others. An
account that is not in `passwd` any more has no uid to look for; its rows go when the uid is given again. A
line that is not a row as the agent writes it goes as well, and a table that is not read or not replaced
is emptied, since the panel writes it anew within a minute. Only when it cannot even be emptied, or when the
directory is open to other writers, is the account neither removed nor made. A server without the directory
has nothing to remove. An `agent.yaml` without the class `mail_signing` does not stop the accounts: the
same is done then under `/`. The signer notices a changed table within seconds, by itself.

One short window stays after a `userdel` by hand. The panel still has the row of the old user as active, so
a table it writes between `useradd` and the record of the new user names the uid for the domains of the old
account again. Once the new user is recorded two accounts hold the uid, and the next table gives it to
neither. Closing the user in the panel, instead of `userdel`, leaves no such window.

**Beside a filter of the server** ([09-operations.md](09-operations.md)) the setup makes neither the
directory nor the sealing key, and nothing leads to the signer. There `hosting.mail.sign.set` checks the
table it was given, writes nothing and answers with the reason `own_filter` and every entry in `skipped`,
since nobody signs and nothing is wrong; `hosting.mail.sign.state` says the same reason and no keys. Only
when postfix has no service `keel-cleanup`, and either a filter or the mark below, is the missing directory
taken so. The mark counts because the setup reads `main.cf` as it is written and the agent sees the values
in force: a setting that names an empty one is a filter to the first and none to the second. In every other
case it is `host.error.not_found`, as it is for the operations on a key. The setup leaves `agent.yaml` as
it is there, so on a server of an earlier release the class `mail_signing` may be missing, and then the
agent refuses all five with `host.error.policy`, as any operation of a class that is not granted. The mark
`/etc/keel-mail-filter/own-filter`, which everybody may read, tells the panel which server that is.

**The table is only as good as the wiring of postfix.** The signer believes the header that
`keel-cleanup` puts on a letter. Root may change postfix at any time, so `hosting.mail.sign.set` asks
`postconf` for the wiring in force before it looks at the table it was given. When the wiring is not safe,
or postfix cannot be asked, the agent empties the table, which ends every signature, and says why in
`doubt`: a `reason` for the panel and a `detail` for people.

| `reason` | When |
|---|---|
| `unread` | `postconf` is missing, fails or does not end |
| `own_filter` | the mail goes through a filter of the server, beside which the setup wires nothing, or nothing leads to the signer and the setup has left the mark `own-filter` |
| `rules_skipped` | what the setup refuses with `own_milter`: `no_header_body_checks` without such a filter |
| `not_wired` | `pickup` does not lead to `keel-cleanup`, or a service of that name does not use the rules, the socket and the daemon name of keel, without which the signer signs nothing |
| `other_service` | another service than `pickup` names `keel-cleanup`; a letter from the network would get there with a header of its own making |
| `sender_line` | `mail_name` holds a control character, or `myhostname` is empty or holds a space or a control character: the rules would not know the line in which postfix names the sender, and a forged one would be the only one left |

The rules live in the module `wiring` of `hosting-mail`. The setup of the bundle uses the same ones, and
the last two reasons are the ones the operation adds. The check reads the files of postfix: a service
that root has taken out of `master.cf` stays in force until postfix is reloaded. Between two writes the
table stays as it is, so a wiring that root makes unsafe later is noticed by the next call and not
before it.

A panel that was taken over can bind any user the table takes to any domain that has a key here, and so
have a site of its own send signed letters of that domain, and it can remove keys. It cannot carry a key
away, and it cannot make the signer believe a letter that came from the network.

### What the panel signs

Every mail domain is signed without anyone asking for it, whether it was made today or before the panel
could sign. `hosting_mail_key` holds a row per key: the domain and its account, the `selector`
`keelYYYYMMDDxxx`, the public key, `sealed`, the state and its dates. The three signs after the day are
random: a domain that is deleted and added again the same day has a new key, and resolvers elsewhere may
still hold the record of the old one, so the new key needs a name of its own. A key made before with
`keelYYYYMMDD` or `keelYYYYMMDD-2` keeps its name. A domain has at most one key in the
state `new` and one that is `signing`; one that is `retired` signs nothing. No function, log line or
error carries `sealed`: `hosting.mail.key.get` answers the selector, the kind, the state and the dates of
the keys of a domain, to its account. With them go `signing`, the word of the domain in the list of the
mail domains, and `startsByItself`: a new key begins to sign without anybody's help. Both ask the signer:
`signing` is `stopped` while it does not run or the wiring of postfix gives a doubt, and nothing while the
agent does not tell, and `startsByItself` is true only when it runs without a doubt and the setup of the
mail is finished.

A key is made right after the domain is, and the job `hosting.mail.sign`, which runs every minute, does
the rest and repeats whatever did not succeed:

1. A mail domain without a key gets one, at most 50 a run. On a server without the signer the job asks
   again every three minutes, so the domains get their keys soon after the setup.
2. The record of a new key goes into the zone of the domain through `DnsProvider::place`, once: a record
   somebody deletes is not put back by the job. When the zone is elsewhere or the name is taken, the key
   stays `new`, the record is shown for copying by `hosting.mail.record.list`, and the place is tried
   again every ten minutes.
3. A new key begins to sign when the resolver of the server answers with one record at its name, and this
   record holds this very key. A lookup that fails counts as no record. Before that the letters leave as
   they did, so a domain loses nothing while it waits. The lookups of a run end after 30 seconds, and the
   next run goes on after the last key this one had the whole 10 seconds of a lookup for, so every key
   gets its turn, also behind domains whose servers do not answer. A resolver
   that is the server itself also answers for a zone that is held here and delegated elsewhere, so such a
   domain may begin to sign while the world does not see its key. That is harmless: a signature whose key
   cannot be found counts as none (RFC 6376).
4. The table is drawn from the database and sent whole with `hosting.mail.sign.set`: for each key that
   signs, root and the users of the account the domain belongs to.

**Whose users.** `HostingUsers::uids` names the users of an account that are active and were confirmed on
this server. A number that two accounts hold goes to neither. A key is bound to its domain together with
the account of the domain by one foreign key, and the table leaves out a row whose account differs. A
closed user leaves the table before the account of the system is removed, since the next user may get its
number: `HostingUserWatch` of the `api` of `hosting-users` is called first. While it fails, the account of
the system stays, locked, and `hosting_user_removal` keeps its name, uid and home, since the row of the
user is gone by then. The panel tries again after 5 seconds and then ever more rarely, every five minutes
at most, also after its restart, and removes the account once the table is written, provided that its uid
and home are still the ones kept. Until then the problem `hosting.user.removal` names the account and the
reason, or `hosting.user.removal_not_locked` when the account could not even be locked. When a user has
been made under this name since, the account is that user's: it is neither locked nor removed, and the row
goes. After a restore of the panel no account is removed by such a row, because it may have been given to
somebody since: the problem `hosting.user.removal_restored` leaves it to an administrator and goes away
once the server has no such account.

**One at a time.** A mutex of the process and an advisory lock of the database are held together over
every change of the keys on the server and of the table, so two runs, or a run and a deletion, never
undo each other. The table is also written at the start of the panel, or by the next run of the job when
the agent does not answer yet. A domain whose key the server does not have is not in the table in force,
so it counts as not signed until the key is back.

**What goes with a domain.** The deletion of a mail domain or of its account withdraws the records of its
keys and, after the commit, writes the table and removes the keys. A DNS that refuses does not hold the
deletion up: a record without a key proves nothing. A key on the server that no row knows, as after a
crash between the two, is removed at the next start of the panel. A key whose file could not be read is
left alone.

**After a restore.** The keys are not in the archive of the panel, `sealed` is. A key that signs and is
not on the server comes back from its sealed copy by itself, with the same selector, and nobody has to
change DNS. On a server with another sealing key the copy does not open: the key is retired with the
reason, the domain gets another one under a new selector, and until that one signs the problem
`hosting.mail.key.lost` names the domain. The retired row keeps `sealed`, but the panel does not go back
to it, so the sealing key of the old server has to be in place before the panel starts with the restored
database. One refusal is not enough to retire a key: the agent is asked for `hosting.mail.sign.state`
first, and while it refuses the whole class no key is given up.

**What does not fit.** A request to the agent is kept under 900 000 bytes, and the bounds of the table
above are kept too. Domains that do not fit, those that signed last, and domains with more than 999 users
are counted by the problem `hosting.mail.sign.left_out`, and so is a domain that gets no key because the
directory is full. A table that was not written three times in a row, or a wiring of postfix that is not
safe, is the problem `hosting.mail.sign.failed`.

**A filter of the server.** With the doubt `own_filter` nothing is signed and nothing is wrong: no problem
is raised, no key is asked for again and the DKIM row of the check says who handles the mail. Where the
agent refuses the class `mail_signing`, the panel knows such a server by the mark
`/etc/keel-mail-filter/own-filter`. A refusal without the mark stays a refusal.

The list of the mail domains shows in `signing` what a domain does: `signing`, `new`, `none` without a
key, `stopped` when the table with it is not in force, and nothing while that is not known.

**An unfinished setup.** While a domain is not signed, the list and the check say that the setup of the
mail is not finished when the agent calls the program `mail` absent or partial. The panel asks once for
all callers, waits 3 seconds and keeps the answer for 15, also one it did not get, about which it says
nothing. It says nothing either when the doubt is `own_filter`, `rules_skipped` or `other_service`: that
mail may be signed by somebody else, and the setup may refuse such a server.

### The tasks by the clock

`hosting-schedule` keeps for each hosting account the list of what it runs by the clock. The crate is
behind the cargo feature `access` of `bin/keel`, which is among the default ones and not yet in the
release builds. The panel keeps the tasks and hands the lists to the agent. The agent keeps the lists,
starts what is due and keeps how it ended; it needs no panel for that, and nothing in the panel reads
the results yet. All are under the class `schedule` of `panel`:

| Operation | Takes | Answers |
|---|---|---|
| `hosting.schedule.put` | `account`, `over`, `replace`, `closed`, `tasks`: the whole list of one account | `fingerprint` of the list it wrote, `null` for an empty one, whose file goes |
| `hosting.schedule.look` | `after`, a name | `accounts` in the order of their names, each with `uid`, `fingerprint`, `closed`, its `tasks` (`id`, `fingerprint`, `next`, `run`) and `crontab`, the number of lines cron runs for it; `next`, the name to go on after; `round`, the last round of the duty |
| `hosting.schedule.run` | `account`, `task` | `run`, the id of the run that now waits for its turn |
| `hosting.schedule.stop` | `account`, `task`, `run` | `run`, or `null` when it only waited |
| `hosting.schedule.take` | `series`, `after`, a number | `runs`, the results after that number, `more`, `series`, and `lost`, how many were replaced before anybody took them |
| `hosting.schedule.start`, `.settle` | what the duty hands them | the agent alone calls them |

A task has an `id`, `enabled`, a `kind`, `command` or `address`, its text in `command`, a `schedule`
with its `timezone`, `runSeconds` and, when it wants less than the policy gives, `memoryMb`. `put` holds
the lock of the host, takes the uid from `passwd` and checks the rest itself: at most 100 tasks, a text
of at most 4096 bytes without control characters other than a tab, an address of `http` or `https`, a
schedule that comes at least once, and limits within the class. The schedule and the limits are checked
of a task that is enabled and new or changed: a list written under a wider class can still be closed, and
its tasks turned off or removed. `closed` marks the list of a suspended account; its tasks have no `next`, and neither has one
that is not `enabled`.

`over` is the fingerprint of the list the caller means to replace, or `null` for none. With another list
there the answer is `host.error.conflict` and nothing is written. The answer does not tell the
fingerprint, since the journal keeps the text of a refusal. The caller asks `look` and compares: when
the fingerprint is that of the list it wanted, an earlier call has written it although its answer was
lost. For an empty list the same is told by no fingerprint.

A list is `/var/lib/keel-schedule/accounts/<name>.json`, `0600` in directories of root with `0700`,
replaced as a whole by a rename. It carries a `version`, the uid and the home of the account. A
file that is a link, belongs to another, is open to others, has another version or does not parse is not
replaced, and nothing of it is started. `look` names it in `listUnknown` and answers for the others.
When the list is read and the state of its runs is not, `runsUnknown` tells why, and no task has a `run`.
`put` with `replace: true` and no `over` takes its place: the old file stays beside it as
`<name>.broken`, `0600`, the last one alone. What is no plain file is left for a person. A crontab that is not read is
`crontabUnknown`. A name that has a crontab alone is told when it is an account of `panel`: when the
policy refuses it, for its home for instance, the reason is in `crontabUnknown`, and names of the system
and of other products are left out. The crontabs are read in `/var/spool/cron/crontabs`; another
`tools.cron_spool` does not change that. One answer has at most 200 names and stops after 10 000 tasks, under the 4 MiB the
panel takes from a node.

The list goes with the account, by name, and with it what runs, the state, the results and
`<name>.broken`: before an account is deleted, before one of that name is made, and also where
`agent.yaml` has no `panel` or no class. The list goes first, so nothing starts any more; then the jobs
are cancelled, every process in `keel-panel-<uid>.slice` is killed at once and the slice is stopped, so
the next owner of the uid does not take over its processes or its counters. Once a minute the agent also removes the lists of names that are not in
`passwd`.

A command and an address may carry a password. They are in the file alone: no answer, error or line of
the journal repeats them, a refusal names the task by its id, and `look` tells no line of a crontab.

**The panel.** The tasks are rows of `hosting_schedule_task`, at most `hosting.schedule.max` of an
account, and `hosting_schedule_run` is for their runs, which nothing writes yet; `hosting.schedule.keep`
says how many of a task are to stay. A change is committed first, and then the whole list of the
hosting user is compared with what `look` tells and written with `put` when the fingerprints differ. A
conflict starts the comparison again, three times in all. A list that did not reach the agent stays
`pending` on its tasks, a refusal that asking again will not change stays `error` with its key, and both
are tried again with a growing pause; the detail of the agent goes only to the log. The list of a
suspended or deleted account, or of the part when it is off, is written closed. At its start, hourly and
after a change of the hosting users the panel compares every list; one of a name without a hosting user
is removed. A command and an address are secret parameters, they are in no result of a change, and an
assistant gets none with the lists it reads.

When the agent refuses a list with `host.error.args`, as it does for one task that is enabled, new or
changed and over the limits of the class, the panel first writes the tasks the agent has to take, those
turned off and those it already holds unchanged, and then adds the others one by one in the order of
their ids. A task it does not take stays out of the list, its row goes to `error` with the reason, and
it is asked again hourly or after a change. So one such task holds back no removal, no switching off and
no suspension of the others, and a changed task the agent did not take no longer runs on the server in
its former form.

**The schedule.** Five fields of numbers, `*`, lists, ranges and steps, with the English short names of
months and days; no `@reboot`, no seconds, no `L`, `W` or `#`. A day of the month and a day of the week
together mean either. Where both are limited, neither may start with `*`: cron reads `0 0 */2 * MON` as
the Mondays among those days, others as those days and every Monday, so it is refused. `when::next` finds the next time for the form and for the agent alike. When the
clocks change, a schedule of exactly one minute and one hour is made up for: a time the clock jumps over
comes right after the jump, and one it repeats comes once. Any other schedule, `0,30 2 * * *` as well as
`*/30 * * * *`, follows the clock: what falls into the missing hour is left out, and what falls into the
repeated hour comes twice.

**The duty.** `hosting.schedule.tick` goes its round every five seconds, on a thread of its own:

| Case | What happens |
|---|---|
| a time has come | the task waits for its turn: by the planned time, and at the same time the account served longest ago goes first |
| the queue | at most `at_once` runs on the server and two of one account |
| it waited ten minutes, or its next time has come | `skipped`, reason `queue` |
| the last run still goes | the time is counted in `overlapped` of that run, and nothing starts |
| the agent or the server was away | the last time runs once when it is at most 15 minutes old; the others are one result, `skipped` with the reason `missed` and their number in `times` (counted up to about a thousand) |
| the clock went back | a time that was handled does not come again |
| a task is turned on, gets another schedule, or its account is opened | it goes from the next time on |
| `host.error.busy`, as while an account is deleted | the task goes back into the queue |

An account whose task cannot start for another reason waits for the next round alone, and the reason is
among the `problems` of `round`. After three accounts that were `busy` the round starts nothing more.

`hosting.schedule.run` goes through the same queue and works for a task that is not `enabled`. It is
refused with `hosting.schedule.error.running` while a run of the task goes and while one asked for by
hand waits already, and with `host.error.args` when the schedule or the limits of the task would not
pass today. `closed` refuses it. A planned time that waits in the queue does not refuse it: the run
asked for by hand goes, and the planned time is counted in its `overlapped`.

**A start.** The operation reads the list and the state again and compares the uid and the home of the
list with `passwd`. When they differ, or the task no longer fits the limits of the class, the run is
`failed` with the reason `account` or `limits`. Every planned time gets a run id of its own. The state
is written before the job is started, so after a power cut a run may be missing and is never doubled:
one of which the agent finds nothing is `interrupted` and is not repeated. A start that failed is
`failed` with the reason `start`, is not repeated either, and is stopped when it reached systemd all
the same; the cause is in the journal of the agent.

A run is a job of the agent as the account (see "Jobs"), without network limits, in the journal
`keel-tasks`. The text of a command is a credential, `/bin/sh` reads it from there, and neither `ps` of
another account nor `systemctl show` tells it. An address is opened by `/usr/bin/curl` as the account,
with the address in a credential too: `http` and `https` alone, also after a redirect, at most five
redirects, `[` and `{` taken as they are, and an answer of 400 or more is a failure (exit code 22) with
the text of the answer as its output. What a run leaves in the background ends with it.

The journal takes 20 000 lines of a run in 30 seconds, and more while it has room. What a run prints
above that is dropped, so the output of one that floods may lack its last lines.

**Results.** `outcome` is `done`, `failed`, `time`, `memory`, `stopped`, `interrupted` or `skipped`,
with `exitCode` or `signal` where there is one and `reason` for the rest. That of a failed one is an
open list: `start`, `account`, `limits` or the word of systemd for its end, such as `resources`. A
stopped or a skipped one has `suspended` or `removed`, a skipped one also `queue` or `missed`, and one
stopped by hand has none. The output is its last 200 lines and 16 KiB, with control characters replaced;
`outputCut` tells that there was more, `null` that it could not be read.

The results wait at the agent until the panel has them. `take` answers up to 100 from the lowest number
on. A call with `after` tells that everything up to that number arrived, and the agent forgets it; the
panel writes the results down first and asks for the next ones then. `series` names the row of numbers.
With another `series`, or with a number the agent has not reached, as after a restored copy of
the server, everything is told again, and the run id tells what is known already. The agent keeps 5000
results or 50 MB; beyond that the oldest go and are counted in `lost`.

**State.** `/var/lib/keel-schedule/state/<name>.state` has the last handled time of every task and the
run it has, `results/` a file for each result and `series`. Both are of root alone, like the lists. A
state that does not parse stops every start of its account, since a run of it may go; `put` with
`replace: true` stops the slice of the account and begins a new one.

**A suspension.** `put` writes the closed list, then cancels the runs and stops the slice. When it ends
halfway, the next round of the duty goes on with it. A run of a task that is no longer in the list ends
the same way.

`round` of `look` is `null` until the first round: `secondsAgo`, `going`, `waiting`, `atOnce` and
`problems`, such as a list that cannot be read. While `secondsAgo` grows, nothing starts.

The agent writes two files before the first start and whenever they differ from what it would write,
and tells systemd: `/etc/systemd/system/keel-panel-.slice.d/limits.conf` with the limits of all runs of
one account together, and `/etc/systemd/journald@keel-tasks.conf`, which keeps the journal of the tasks
to 200 MB, apart from the journal of the server. An administrator who wants other values for the
journal puts them into `/etc/systemd/journald@keel-tasks.conf.d/`. `uninstall.sh` removes both files,
with `--purge` the journal as well. When a run ends, a last step of systemd writes its end down inside
the same slice. So that this step always finds a free process, the slice has room for eight processes and
64 MB more than one run may take, even when the class says less.

| Key of `schedule` | Default | Meaning |
|---|---|---|
| `at_once` | twice the cores, from 4 to 16 | runs on the server at once, from 1 to 48 |
| `memory_mb` | 512 | memory of one run, at least 16 |
| `tasks` | 64 | processes of one run, at least 16 |
| `run_minutes` | 360 | the longest a run may take, at most 7 days |
| `account_memory_mb` | 1024 | memory of all runs of an account together, not below `memory_mb` |
| `account_tasks` | 100 | processes of all runs of an account together, not below `tasks` |

### PostgreSQL for clients

The databases of clients never live in the server that holds the database of the panel. Installing
the program `postgresql` makes a second server, the Debian cluster `17/clients`, with its own
operating-system user, data directory, port, socket and unit; the program counts as installed when
that cluster is there, and the packages alone do not make it so. The agent holds the names; no
request can name another cluster, user or path.

| What | Where |
|---|---|
| owner and only superuser | the system user `keel-panel-pg`, no shell, no home |
| data | `/var/lib/postgresql/17/clients`, of `keel-panel-pg` |
| configuration | `/etc/postgresql/17/clients`, of `root:keel-panel-pg`, directories `0755` and files `0640` |
| settings of the panel, the mark that the cluster is its own | `conf.d/keel-panel.conf` there, written by root |
| socket and PID file | `/run/keel-panel-pg`, made by `/etc/tmpfiles.d/keel-panel-pg.conf` |
| unit | `postgresql@17-clients`, with the drop-in `postgresql@17-clients.service.d/keel-panel.conf` for the PID file |
| access | `pg_hba.conf` with six lines in this order: `peer` on the socket for `keel-panel-pg`, `scram-sha-256` on the socket for `keel`, `reject` for `keel` from every address, `scram-sha-256` from `127.0.0.1` and from `::1`, `scram-sha-256` on the socket for everyone else; the server listens on `127.0.0.1` and `::1` only |

- **Port.** Without `port` it is the first free one from 5433. A port of any other cluster, a stopped
  one included, of any program that listens on it at `127.0.0.1` or `::1`, and 5432 are refused with `host.error.port` before a job
  starts, and checked again before the cluster is made. A repeat on an existing cluster keeps its
  port and refuses another one. The agent reads the port of the cluster from its `postgresql.conf`
  alone, so a port an administrator sets in another file of `conf.d` is not seen, and asks
  `pg_lsclusters` about every other cluster one by one, never about this one.
- **Socket.** The panel signs in through the socket alone, because any local process may listen on the
  port while the server is down. Before the agent sets a password, and again after `systemd-tmpfiles`
  has made the directory, it checks `/run/keel-panel-pg` without following a link: a directory, of
  `keel-panel-pg`, writable by nobody else, open for reading and passing to others, so that the unit
  of the panel, which runs as `keel`, reaches the socket. Anything else is `host.error.foreign`, and
  no password is made. `/run` belongs to root, so nobody else can put another directory in its place.
  The clients sign in through the socket for the same reason: a customer with a shell may listen on a
  loopback port the server does not hold and ask whoever connects for a clear-text password, while
  nobody but `keel-panel-pg` can put a socket into the directory.
- **Loopback.** The server takes both addresses of the loopback, so that `localhost` leads to it
  whichever of them a client tries first. PostgreSQL only warns in its log about an address it cannot
  bind and starts as long as one of them is left, so a host without IPv6 starts it as well, and so
  does one where another program holds one of the two. An application that uses TCP is therefore
  told to set `require_auth=scram-sha-256`: SCRAM shows the password to nobody.
- **Release.** The server needs the package `postgresql-17`. When it is neither installed nor among the
  packages `apt-get --simulate` would install, as on Debian 12, the first step of the job answers
  `host.error.unsupported`, before any package or account changes.
- **Repeats.** The mark `postgresql-17-clients.unfinished` in `software_dir` is written before the
  first change and removed after the server has started and answered; until then `start.conf` says
  `manual`, so a reboot does not start it. While the mark is there the program is `partial`, the
  service and `host.postgres.login` answer `host.error.interrupted`, and the next install clears what
  is left and starts over; without the mark an install never clears anything. On a ready cluster it
  writes `pg_hba.conf` and `conf.d/keel-panel.conf` anew, since a later version of the agent may write
  them differently, and reloads the service when it runs; open sessions stay, and a change of
  `listen_addresses` or of the PID file waits for the next restart of the service. A cluster whose data
  belongs to another user or whose `postgresql.conf` names another data directory is
  `host.error.foreign` for every operation, with the mark or without it, and so is a finished one
  without the settings of the panel; the program is then `foreign` in `host.software.list`.
- **Remove** takes a running, empty cluster only. The agent asks the server itself for databases and
  roles besides its own, stops it, looks through the files once more, and starts it again with
  `host.error.held` when something appeared meanwhile; a stopped one is `host.error.stopped`, since it
  cannot be asked. `start.conf` says `disabled` before anything is deleted, so a removal cut short by a
  reboot does not bring the server back. The user and all packages stay.
- **The owner is not trusted by root.** Whoever controls `keel-panel-pg` controls the data, and the
  scripts of `postgresql-common` that systemd runs as root follow the configuration: a
  `data_directory` or a link `pgdata` in it makes them stop another server, `environment` and
  `pg_ctl.conf` reach the command line. So the whole configuration is handed to root before the first
  start, through directory descriptors and without following links, and the server only reads it
  through its group. A configuration with one entry that is not of root, or that others may write to,
  is `partial` and used by no operation; an install stops the server without the scripts, writes the
  configuration anew, keeps the data and the port, also when the request names another one, and
  starts it; a removal is refused with `host.error.interrupted` until then; every other setting is then the
  built-in one of PostgreSQL.
- **Nothing of the owner runs while root works on its files.** Before a cluster is made, repaired or
  deleted, the agent stops the service, deletes the crontab of `keel-panel-pg`, ends every process of
  its uid and refuses to go on while one is left. Jobs of `at` are not looked for. `pg_dropcluster`
  is not used, because it deletes what the configuration and the links in the data name: the
  directories and the log are deleted from the descriptor of their parent, a link as a link.
- **Errors.** `pg_lsclusters` prints the line of a configuration it does not understand, and
  `postgresql.auto.conf`, which the owner of a cluster writes, may include any file. So the agent does
  not run it over the files of `keel-panel-pg`, and when it fails on another cluster the answer
  carries a fixed sentence and the text goes to the journal of the agent only. The scripts systemd
  runs to start, stop and reload the server still read that file as root; what they print stays in
  the journal of the unit.
- **Service.** `systemctl` cannot enable an instance of a cluster, so `boot` writes `start.conf`
  instead: `disabled` before the stop, `auto` before the start, and `enabled` of `host.service.status`
  comes from there. A plain start of a disabled cluster is `host.error.stopped`.
- **Login.** `host.postgres.login` creates or updates the role `keel`: `CREATEDB`, `CREATEROLE`, no
  superuser, member of `pg_read_all_stats` and `pg_signal_backend`. The password is 32 bytes of
  `/dev/urandom`; the server gets only its SCRAM verifier, on the standard input of `psql` run as
  `keel-panel-pg`, and the password itself is in the answer and nowhere else. `CONNECT` on `postgres`
  and `template1` is taken from `PUBLIC`; the databases of clients are closed by the panel as it makes
  them.

### Installing and removing MariaDB

The program `mariadb` is the server of the distribution, `mariadb-server` with `mariadb-client`, and
the service `mariadb`. The agent makes no second server and takes no port. No branch of the code
deletes or overwrites anything in `/var/lib/mysql` or `/etc/mysql`; the one file the agent adds there
is its own.

- **A server that was there before is not touched.** When `mariadb-server` is installed and no mark of
  an unfinished installation says otherwise, an installation only adds a missing package or finishes
  a broken one. It writes no settings, asks the server nothing and starts nothing but a server whose
  removal was cut short (see "Repeats").
- **Before the packages.** Both operations need `mariadb` in `services` of the policy and the entry
  `mariadb` in `exec_allow`, since without them the agent could neither stop the server nor ask it;
  else the program is not `allowed` and a request answers `host.error.policy`. An installation is
  refused with `host.error.foreign` when another MySQL server is installed, or when `/var/lib/mysql`
  is a link, not a directory, or does not belong to the user `mysql`, and with `host.error.port` when
  any address of the host listens on 3306, by `/proc/net/tcp` and `/proc/net/tcp6`. A list that cannot
  be read ends the job.
- **Data the package would move.** When `/var/lib/mysql` holds data of a version it cannot take over,
  `mariadb-server.preinst` of Debian renames that directory and `/etc/mysql/debian.cnf` and starts an
  empty server. The agent asks the same questions first and answers `host.error.foreign`, saying what
  it found. The newest `debian-<version>.flag` counts, `5.7` next to the file `undo_001` being 8.0. It
  may not be newer than the first two numbers of the version apt offers, nor lie between 5.7 and 10.0,
  and `undo_001` without any flag is refused as data of MySQL 8.0. A flag or an offered version that
  cannot be read is refused too. The script does not look at `mysql_upgrade_info`, nor does the agent.
- **Closed from the first start.** The Debian package starts the service inside apt. So right before
  apt, and only while `mariadb-server` is not installed, the agent writes
  `/etc/mysql/mariadb.conf.d/70-keel-panel.cnf` with `bind-address = 127.0.0.1`, `root:root` and
  `0644`, through directory descriptors, without following a link and by a rename. A file of that name
  that is already there, a link included, stays as it is.
- **The server is asked.** After `systemctl enable --now` root signs in over the socket and reads
  `@@bind_address`, `@@skip_networking` and the accounts. Every address has to be a loopback one,
  unless networking is off, and there may be no nameless account and no `root` of another host. Files
  in `/etc/mysql` that come later in the alphabet are stronger than the one of the agent, and accounts
  may come with data an earlier server left, so this is what decides. The agent does not stop at the
  words of the server: by `/proc/net/tcp` and `/proc/net/tcp6` nobody may listen on 3306 outside the
  loopback, and `mariadb.socket` has to be off, since systemd would open the port for it at the next
  start of the host. That unit is named in the reason and left as it is. When something else is found,
  or the server cannot be asked, the service is stopped and taken out of the start of the host, and
  the job ends with `host.error.foreign` and the reason. The agent changes no settings and no accounts
  to get past it.
- **Remove** takes a running server that holds nothing. The agent asks it for databases besides the
  system ones and `keel_agent`, and for accounts and roles besides `root`, `mysql`, `mariadb.sys`,
  `debian-sys-maint` and the `keel.definer.` ones of `localhost`. What is found is `host.error.held`
  with at most 10 names of each kind, each cut to 64 characters; no password or hash is read. A server
  that does not run is `host.error.stopped`, except when the mark of an unfinished installation is
  there: the panel never took that server for its own, so one that is down is removed unasked, while a
  running one is asked with the mark as without it. apt may remove `mariadb-server` and packages
  `mariadb-plugin-provider-*` that hang on it; any other one, such as `default-mysql-server`, is
  `host.error.conflict` with its name. The server is asked once more right before `apt-get remove`.
- **Not started unchecked.** While the mark `mariadb.installing` is there, during the job and after a
  failed one, `host.service.start` with and without `boot` and `host.service.restart` answer
  `host.error.interrupted` for `mariadb` and its aliases `mysql` and `mysqld`, and a mark that cannot
  be read refuses them too. `stop`, `reload` and `status` work as before.
- **What stays.** `/var/lib/mysql`, `/etc/mysql` with the file of the agent, `mariadb-client` and the
  module `mysql` of PHP. A later installation starts on that data.
- **Repeats.** The marks `mariadb.installing` and `mariadb.removing` in `software_dir` are written
  before the first change, the first one before the settings and the second one right before
  `apt-get remove`. The first goes when the server has passed the questions above, the second when the
  package is gone; both go when a failed job left no server behind. While one is there the program is
  `partial`. A repeated installation goes through all the checks again; a repeated removal asks a
  server that runs, and goes on without asking one that is down when the mark of the removal is there
  and dpkg says that the package is already half removed; a package broken in another way is
  `host.error.stopped`. An installation over an interrupted removal repairs the package on the data
  and the settings that are there. The package is unpacked anew when dpkg had begun to take its files,
  and data that does not fit as above is refused before that. A package that still has its files is
  only configured. The server is treated as one that was there before: a failure does not stop it or
  take it out of the start of the host, and a server that starts with the host and is still down after
  dpkg is started again.
### The class `vm`

KeelVM asks for one class, `vm`, whatever the operation. The shipped section grants the class and
offers nothing, so a node carries no machine until its administrator names a storage and a bridge:

```yaml
    vm: { classes: { vm: { storages: { local: /var/lib/keel-vm/local }, bridges: { br0: { untagged: true, vlans: ["120", "200-299"] } }, limits: { vcpus: 64, memory_mib: 262144, disk_mib: 8388608 }, starts: { at_once: 4, pause_seconds: 5 } } }, drop_in_prefix: keel-vm- }
```

| Field | Meaning | Values | Without it |
|-------|---------|--------|------------|
| `hypervisor` | the socket of libvirt | an absolute path | `/run/libvirt/libvirt-sock` |
| `state` | where the agent keeps what it knows about the machines of the node | an absolute path without a link in it | `/var/lib/keel-agent/vm` |
| `storages` | the directories machines may live in, by name | a name is 1 to 32 lowercase letters, digits and `-`, no `-` at either end | none |
| `bridges` | the bridges machines may join, by the name of the interface | a name is 1 to 15 lowercase letters, digits, `_`, `.` and `-`, a letter first | none |
| `bridges.*.untagged` | whether a machine may join without a VLAN | `true`, `false` | `false` |
| `bridges.*.vlans` | the VLANs a machine may join with | quoted numbers and ranges, `"120"` or `"200-299"`, from 1 to 4094 | none |
| `limits.vcpus` | the most processors of one machine | 1 and more | 64 |
| `limits.memory_mib` | the most memory of one machine | 1 and more | 262144, 256 GiB |
| `limits.disk_mib` | the most one disk may grow to | 1 and more | 8388608, 8 TiB |
| `starts.at_once` | how many machines may be starting | 1 to 64 | 4 |
| `starts.pause_seconds` | how long a start keeps its place after it is done | 0 to 60 | 5 |
| `images.size_mib` | the most the file of one image may take, as it comes and after it is converted | 1 and more | 32768, 32 GiB |
| `images.networks` | the networks images may be downloaded from although they are not public, or are the node itself | a list of quoted networks, `"10.20.0.0/16"`, without bits set behind the prefix | none |
| the counts | how many storages, bridges and VLANs a node offers | at most 64 storages, 256 bridges and 2048 separate ranges of VLANs on all bridges together; ranges that touch or overlap are one | |

A path is absolute, is not `/` and has no `.` or `..` in it. The directories of the storages and
`state` are different ones, and none lies in another. An unknown field is refused at every level.
Any broken rule fails every operation of the class with `host.error.policy`, and the text names the
field and its limit but never a path: a call and its answer speak of a storage by its name alone.
The limits hold for one machine and one disk. They are the ceiling of the node, above whatever the
panel allows a customer, so a panel somebody broke into does not pass them.

A bridge that carries VLANs is an ordinary Linux bridge and must have `vlan_filtering` set to 1:
libvirt puts the tag on the port of the machine, and a bridge that does not filter ignores the tags
and joins all of the machines into one network.

The `vlan_default_pvid` of such a bridge, the VLAN each new port begins in, must be 1, as the kernel sets it,
or 0. libvirt takes the port of a machine out of VLAN 1 and of no other, so with 10 the machine would hear the
network 10 beside its own. On any other bridge `vm.net.apply`, `vm.net.check` and `vm.machine.start` refuse a
machine with a VLAN: `host.error.unavailable`, with the command that changes the option. The command also moves
each port whose untagged VLAN is the old default, the uplink and the bridge itself among them, to the new one.
The probe tells the panel that VLAN, and the screens of the node and of the network give the same command.

| Operation | What it answers |
|-----------|-----------------|
| `vm.host.probe` | the boot id, the kernel, the architecture, the threads that are online, the memory, whether `/dev/kvm` is there, whether AppArmor is on in the kernel and whether libvirt keeps the machines apart with it or with SELinux (`confined`), the versions of libvirt and QEMU or the key of the error they answered with, the limits, and each storage and bridge of the policy as it was found |
| `vm.host.inventory` | the boot id, whether the node is going down (`stopping`), and the machines libvirt or the agent knows, 1 to 200 a page in the order of their ids: whether libvirt has it (`defined`), state, its reason, autostart, whether the description could be read (`described`), the MACs of the interfaces, the addresses, the ownership, the epoch, the revision, the `set` and the `making` of its record, and as `strange` what lies in its folders and [has no record](14-backups.md#sets-of-files) |
| `vm.machine.put` | writes the record of a machine: epoch, revision and description. Answers with what was kept. `vm.machine.error.files` when there is no record and the files in the storages [do not tell their set](14-backups.md#sets-of-files), or when a storage names a set the record has never run with |
| `vm.machine.quarantine` | takes the right to start the machine away and leaves it as it is, running or not. A machine without a record is `host.error.not_found`, and its epoch is used up all the same |
| `vm.machine.start` | starts a machine that is off: describes it to libvirt anew and answers with the exact `machineType`. A machine that has a process already is a success, paused or not. `vm.machine.error.set` while [another set of files](14-backups.md#sets-of-files) is being made for it |
| `vm.machine.shutdown` | presses the power button and does not wait for the guest to end |
| `vm.machine.stop` | takes the power away, from a machine that hangs too |
| `vm.machine.reset` | presses the reset button of a machine that runs |
| `vm.machine.reboot` | asks the guest of a machine that runs to reboot |
| `vm.machine.resume` | lets a paused machine run on |
| `vm.machine.forget` | removes the description of a machine that is off from libvirt, then its UEFI variables, its seed, its unfinished disks and its unfinished set with their jobs, its empty folder and at last its record; `host.error.exists` while the machine is not off or a storage has a disk or a snapshot of it |
| `vm.seed.write` | writes the disk a guest reads its name, network and secrets from at its first start |
| `vm.set.make` | prepares another [set of files](14-backups.md#sets-of-files) for a machine that is off, beside the one it runs with: `vm.machine.error.set` while another one is being made, `vm.disk.error.shrink` for a disk smaller than its source |
| `vm.set.switch` | puts the prepared set in the place of the one in use and moves the former one to the trash; `vm.set.error.gone` when the set is not there, not finished or not that of the description |
| `vm.set.drop` | removes a prepared set the machine does not use; `host.error.exists` for one it runs or has run with |
| `vm.storage.prepare` | makes a mounted XFS volume a storage: four directories and the mark |
| `vm.disk.create` | makes a disk of the record from an image of its storage, as a clone, or from nothing; `vm.machine.error.files` when the storage names a [set](14-backups.md#sets-of-files) the record has never run with |
| `vm.disk.grow` | makes a disk bigger, of a machine that runs or is off; `vm.disk.error.shrink` for a smaller size |
| `vm.disk.trash` | moves the disks of a machine that is off to the trash, where they stay for 24 hours; `host.error.exists` while it has a snapshot, `host.error.busy` while a disk of any of its sets is open |
| `vm.disk.usage` | the room of a storage and what the machines, the images, the drafts, the works on images and the trash take of it |
| `vm.job.start` | starts one of the four jobs an [image](#the-images) goes through: `image-fetch`, `image-digest`, `image-inspect`, `image-convert` |
| `vm.job.status` | how far the work on an image is: its step, the state of the job, the bytes written and how it ended |
| `vm.job.cancel` | stops the work on an image and removes its files |
| `vm.job.list` | the works on images the node knows, those that go on first, 1024 at most |
| `vm.image.publish` | checks the converted image and gives it its name in the storage |
| `vm.image.drop` | removes an image from a storage; one that is not there is removed already |
| `vm.image.list` | the images of a storage with the size of the disk and the room they take, 1024 at most, and those the node does not take |
| `vm.net.apply` | puts up the rules of the network for a machine, as its record says |
| `vm.net.drop` | takes them away once the machine is off; `host.error.exists` while it is not |
| `vm.net.check` | asks the network whether somebody uses an address of the record already: `vm.address.error.busy`, and the text is the address |

`vm.machine.start` answers within 55 seconds, `vm.machine.stop` within 35, the other four that change the
power within 15, `vm.net.apply` and `vm.net.drop` within 50, those of the jobs and the images within 15,
`vm.net.check`, `vm.machine.forget` and those of the storages, the disks and the sets within 10, the others
within 5.
`vm.host.probe`, `vm.host.inventory`, `vm.job.status`, `vm.job.list` and `vm.image.list` only read;
`vm.net.check` changes nothing either, but holds the lock of its machine. A probe does not fail for
a missing thing: the field stays empty, which is how the panel sees what is wrong with the node. Of a
storage it says whether the path is a directory and not a link (`present`), whether nobody but root can
change what lies there (`private`), the room, whether the file system clones files (`clones`), and whether
the storage is [prepared](#the-storage-and-the-disks) (`prepared`). A storage is private when it and every
directory above it are root's, are no links and are writable by nobody else; a sticky directory such as
`/tmp` does not pass. For `clones` the probe clones a nameless file of 4 KiB, which leaves nothing behind;
`null` means it could not try. Of a bridge it says whether it is there, whether it filters VLANs and which
VLAN its ports begin in (`defaultVlan`). That is `null` when the kernel names none, and the panel then has
no reason to show, while the node refuses a machine with a VLAN there. `confined` is what libvirt says of
itself: AppArmor may be on in the kernel and switched off in libvirt, and then nothing on the node keeps a
QEMU somebody broke out of away from the disks of the other machines. It is `null` when libvirt did not say
so within 0.9 seconds.

The id of a machine and its uuid in libvirt are one number in two spellings, so a machine somebody
made by hand has an id too. An inventory without libvirt is an error and never an empty page, which
would read as a node without machines. A machine that is gone before it is described is left out. One
libvirt does not describe, or describes in a way the agent cannot read, is listed without MACs and
its `described` is `false`. A page ends after 3 seconds with what it has, one machine at least, and
`next` says where to go on.

Every page says as `stopping` whether the node is on its way down, for a power-off or for a reboot. It is
what systemd says of itself: `systemctl is-system-running` answers `stopping` from the moment
`shutdown.target` is queued, before the first service or machine is ended, and until the kernel stops,
whoever asked for it. A planned shutdown whose time has not come is not one yet. The agent asks after it has
looked at the machines of the page, so a machine the shutdown ended never stands beside `stopping: false` for
that reason. When systemd does not answer before the page has to leave, or says a word the agent does not know,
`stopping` is `false`, the journal says why, and the page is as good as any other.

A machine with a record that libvirt does not have is listed with `defined: false` and `stopped`: it
was put and not described yet, or somebody removed the description. `ownership` is `owned`,
`quarantined` or `damaged`, and `null` for a machine without a record, one somebody made by hand.

The addresses are for the eye alone and grant nothing: those of the record and the complete entries
the node has for the MACs of the machine in its own table of neighbours, at most 32. The node does not
ask the guest for them. A guest still decides what it answers there, and until the rules of the
network hold it to its own address it can claim one of somebody else.

The states of a machine are fewer than those of libvirt. `blocked` is `running`, `pmsuspended` is
`paused`, and `nostate` or a number the agent does not know is `unknown`. Every state but `stopped`
has a process behind it, `crashed` and `unknown` too: such a machine is powered off and never started
a second time.

#### How the agent speaks to libvirt

The module `libvirt` of `vm-agent` puts the client of the daemon's own protocol, `vm-libvirt`, behind the
trait `Hypervisor`; nothing else in the product knows that client. An operation has a connection of its
own, opened at the first question and closed politely at the end, so nothing dead survives a restart of
libvirt between two operations. On Debian `libvirtd` leaves after two minutes without a client and
without a running machine, and its socket starts it again: the first call after that waits for the start.

| What | Limit |
|------|-------|
| opening the connection | 2 seconds |
| a method of the trait | 4 seconds in all: the opening, finding the machine, every question on the way and the call itself |
| the list of the machines | 2.5 seconds in all: an inventory closes a page after 3, and needs some of them for the descriptions |
| a description | 1.5 seconds in all, since an inventory asks for one after another |
| a command to the agent of a guest | what the caller says, in all |
| the disk errors of a paused machine | half a second out of the limit of the method |

An error says what may have happened. `Sent::No` means the change did not leave the agent: the connection
did not open, the machine was not found in time, the version did not come. `Sent::Unknown` means it may
have been carried out, may still be, or never will: nothing but a look at the machine later tells, and
"it is off" a moment afterwards does not prove that it stays off. A connection with a question that was
left without a readable answer is dropped, and the next call opens a new one.

| libvirt says | The operation gets | Key |
|--------------|--------------------|-----|
| 42, no such machine | `Missing` | `host.error.not_found` |
| 55, not in this state | `WrongState` | `host.error.exists` |
| 68, a lock of the machine did not come in time; 112, the agent of the guest did not | `Timeout(Sent::Unknown)` | `host.error.timeout` |
| any other error | `Refused` with a sentence of our own and the number | `host.error.io` |
| nothing within the limit | `Timeout` with whether the request had left | `host.error.timeout` |
| the connection is lost | `Disconnected` with whether the request had left | `host.error.unreachable` |
| an answer that cannot be read | `Disconnected` with `Sent::Unknown` | `host.error.unreachable` |
| no connection for whatever reason | `Timeout(Sent::No)` when the time ran out, else `Disconnected` with `Sent::No` | `host.error.timeout`, `host.error.unreachable` |

Only the number of an error is looked at: the words change from version to version. They name paths and
other machines too, so they go to the journal of the agent, cut to 1024 characters with control
characters escaped, and never into an answer.

**A start.** `WrongState` from `start` proves neither that the machine is off nor that it runs. Mostly libvirt
has a process for it already, or is making one at this moment, but it answers the same when something the
machine needs is switched off, a network of its own for one. Whoever hears it looks at the state: a machine
with a process was started, and one that is off was not. `Refused` says that this call started nothing, and
nothing about a call before it. While libvirt starts a machine its state is `paused` with the reason
`unknown`, so such a pause may be the middle of a start whose answer was lost, and not the work of somebody. A
`destroy` that comes while a start still waits for its turn is `WrongState`, and the machine starts after it.

**A power-off.** `destroy` looks at the state first. libvirt kills the process before it takes the lock of the
machine, and while it finds its machines again after its own restart it holds that lock itself: it takes note
of the end, and then tells the call that powered the machine off that the machine is not running. So
`WrongState` for a machine that was on before the call and is off after it becomes a success. A machine that
was off before stays `WrongState`.

**A pause.** A machine paused by its disk is `noSpace` when libvirt names a disk without space, and
`diskError` otherwise. It is `diskError` as well when libvirt does not answer that question. The next machine is
then asked about over a new connection, so one that is stuck does not hide the others; five of them use up
the time of a list, and what comes behind them is `diskError` too.

**A stuck machine.** When the QEMU of a machine leaves a question without an answer, libvirt still lists the
machine and tells its state, but every other question about it, its description among them, waits behind that
one for up to 30 seconds. The agent gives up earlier: such a description is `Timeout(Sent::Unknown)`. A
libvirt that answers nobody is `Timeout(Sent::No)` here, since the machine is looked for first. An inventory
tells the two apart: a stuck machine is listed without MACs and its `described` is `false`, while a libvirt
that answers nobody ends the page. `destroy` ends a stuck machine too, but libvirt asks the process to leave
and kills it only 10 seconds later, so the answer is `Timeout(Sent::Unknown)`. Until the process is gone libvirt
lets nobody near the machine: a look at it and the list of all machines are a `Timeout` too, and so is any
inventory.

The reason a machine is off lives in the memory of libvirt and is `unknown` after its restart.

What the agent asks for and what it leaves out:

- a machine is addressed by its uuid alone, never by its name. Whether it is ours is for the record to
  say, and the operations look there before they change anything;
- a description is always checked against the schema of libvirt, and a disk only grows. For the latter
  libvirt 12.3 is needed;
- an end and a reboot are asked for with the power button, not through the agent of the guest: a guest
  that hangs could hold that call for longer than an operation lives. `reset` and `reboot` go to a running
  machine alone;
- removing a description takes a saved memory, snapshots and checkpoints somebody made by hand with it, which
  libvirt would otherwise refuse to leave. The file of the UEFI variables stays: it lies in the folder of the
  machine and goes with that;
- a libvirt older than 12.8 starts nothing, `Refused` with both versions. The older ones let anybody on the
  node become root and die when somebody types into a console at the wrong moment. Everything else works
  with them, and a probe names the version.

#### What the node remembers

The records under `state` decide whether a machine may be started, so they are root's alone: the
directories below have mode 0700, the files 0600, and no secret is in them. The agent makes `state`
with mode 0700 too, but leaves the rights of one that was there as they are, so that a policy with
`/var/lib` written by mistake does not close it to the whole server.

| File | Holds |
|------|-------|
| `machines/<id>.json` | the record of a machine: `id`, `epoch`, `specRev`, `ownership`, `spec`, `bootId`, the boot the record was last written in, `machineType`, the exact type of its first start, and `set`, `making` and `retired`, the [sets of its files](14-backups.md#sets-of-files). A later `put` keeps the type and the sets |
| `forgotten/<id>.json` | the epoch and the revision a machine was forgotten under, and `at`, when this epoch was used up. It stays for good |
| `operations/<number>.json` | what became of the operation with this number: `op`, `digest`, `outcome`, `at` |
| `operations/key` | 32 random bytes that key the digests, made at the first change |
| `works/<number>.json` | how far the work on an image is: `order` with the storage, the digest, the format, the step, the boot and the size limit, `end` and `at` |

A file is written beside its place, synced, renamed, and the directory is synced, so a power cut leaves
the old file or the new one. Before every read and write the agent checks the directory, `state` and
every directory above it: one that is a link, that belongs to somebody else than root or that others may
write fails the operation with `host.error.io`. A sticky directory such as `/tmp` passes above `state`
only. Names are made of ids and nothing else, and a link in the place of a file is not opened.

A record that cannot be read is `damaged`: cut short, empty, a link, of another version, of another
machine, or writable by others. It is not a machine that is absent. `put`, `quarantine`, `forget` and
whatever asks for the current record answer `vm.machine.error.damaged` and change nothing, since
nobody knows the epoch any more. A human on the node decides: with the file moved away the machine has
no record, and the panel puts it again.

**The epoch** says whose the machine is and grows with every change of the owner. Every change carries
`operation`, `machine` and `epoch`, and an epoch older than the known one is refused with
`vm.machine.error.epoch`. Neither the epoch nor the revision of the description ever goes back:

| The node has | `put` needs |
|--------------|-------------|
| a record `owned` | the same epoch or a newer one |
| a record `quarantined` | a newer epoch: a quarantine uses its epoch up, and a `put` that comes late does not lift it |
| a machine forgotten | a newer epoch: `forget` uses its epoch up too, also for a machine that never was here, so a `put` that comes after it brings nothing back |
| no record, and a `quarantine` came for the machine | a newer epoch: the `put` this quarantine was to stop may still be on its way |

In every case the revision is the same or a newer one, `vm.machine.error.revision` otherwise, and one
revision has one description. An epoch that is used up without a record lives on in `forgotten/`, and
it only grows there.

`put` takes a description made of types, without a path or XML. The number of processors, the memory,
every disk, the storage of every disk and the bridge and the VLAN of every interface are checked against
the policy before anything is written; `host.error.policy` says which limit was not kept. The rest is
`host.error.args`: a name has 1 to 128 characters, no slash, no control character and none that XML
1.0 does not have; a MAC is that of a single card and does not begin with `fe`, which libvirt keeps for
the end of the host. An address is that of a single host: not the unspecified one, no loopback,
link-local, multicast or broadcast address and no IPv4 address written as IPv6, and none appears twice
in one machine.

The first `put` of a machine needs its storages [prepared](#the-storage-and-the-disks), `host.error.io`
otherwise: it looks there for files of the machine that [lost their record](14-backups.md#sets-of-files) and
notes the set in each. A later one does without: a storage that is away for a while keeps no epoch from the
node.

`forget` refuses a machine that is not off with `host.error.exists`, and one libvirt has while the agent
has no record of it with `host.error.not_found`. A machine neither of them has is forgotten already.
Then it opens the storages of the disks: one that is not mounted looks empty, so without the mark of the
storage the answer is `host.error.io`, and the epoch, the description and the record stay as they are. A
storage that root took out of the policy is [lost](#the-storage-and-the-disks) and holds nothing back. For a
machine whose record names more sets than the one in use every storage of the policy has to open. A
machine that still has a disk there, in whatever set, or a snapshot is `host.error.exists`, and nothing is changed: without a record no
operation would find the disk again, so `vm.disk.trash` comes first. After that `forget` uses the epoch up,
removes the description, what libvirt left of the machine (its AppArmor profile under
`/etc/apparmor.d/libvirt` and its logs under `/var/log/libvirt/qemu`, which libvirt keeps for good), the
[seed](#the-seed), the UEFI variables, the unfinished set and disks of the machine with their jobs, its folders
and the record, in this order: the places are known from the record alone, and the seed may hold
secrets. A profile or a log that cannot be removed holds nothing back and is named in the journal. A seed that
cannot be removed is `host.error.io` and a job that has not ended yet
`host.error.busy`; the record stays and the repeat goes on. A folder with something in it the node did not
put there stays, and the journal of the agent says so. Wherever it is stopped, the
machine cannot be started under the old epoch, and the repeat goes on to the end. When libvirt does not
say what became of the removal, the agent looks again and keeps the record as long as the description
may be there.

**A number is done once.** The panel numbers every change and repeats it under the same number after a
lost answer. The agent writes `started` before the work, and after it the answer or the final refusal:

| The number is | The repeat |
|---------------|------------|
| done, or refused for good | gets the same answer, nothing is done |
| started: the agent was stopped, the error passes by itself (`host.error.unreachable`, `timeout`, `busy`, `frame`), or the node has to be mended first (`host.error.io`, `host.error.unavailable`, `vm.machine.error.damaged`) | is done again |
| known with other arguments or another operation | `host.error.exists` |
| at work at this moment | `host.error.busy` |
| written in an entry that cannot be read | is done again, as if it had been started; the journal of the agent says so |
| older than seven days | is done as a new one. Old entries go at most 16 at a time, when a new number comes |

So every operation looks at what is done already before it does anything, and the epoch, not the
journal, is what stops a call that comes too late. When the work is done and the end cannot be written,
the answer is that of the work, and the failure goes to the journal of the agent.

The arguments are in no entry and in no error, since some of them are secrets; an entry keeps their
HMAC-SHA-256 under the key of the node. Without the key a digest of a short secret could be guessed by
trying, and equal secrets under two numbers have two digests. A key of a wrong length or one the agent
does not trust fails every change with `host.error.io`. The remedy is to move the whole directory
`operations/` away, not the key alone: under a new key every number that is there would look like one
with other arguments.

A field that is absent counts as one that is `null`, so an agent that learned a new field of the type
`Option` still knows the calls it took before its update. A new field of any other type, one with a
default too, changes the digest.

#### The description of a machine

`xml::describe` of `vm-agent` writes the XML libvirt gets, from the types of the record and nothing the panel
wrote as text: every value is escaped, and a path comes from the policy and from ids alone. There is no way
to hand over arguments of QEMU, a device of the node, a shared folder or a disk of the network. The domain
is called `keel-<id>`; the name of the machine is its title and nothing looks a machine up by it.

| Part | What it is |
|------|------------|
| board | `q35` on x86-64, `virt` on arm64, always the exact type, `pc-q35-11.1`. The first start takes the newest one of the node and the record keeps it, so an update of QEMU does not change the hardware under a guest |
| firmware | UEFI without Secure Boot, or BIOS on x86-64. The variables lie beside the first disk as `nvram.fd` |
| processor | the level of the cluster, `x86-64-v2` to `v4`, as `kvm64` and the list of the instructions the level adds, each required: a node without one of them does not start the machine. `aes` and `pclmulqdq`, which libvirt calls `pclmuldq`, are required from v2 on as well. Never the processor of the host, which would tie a machine to one node. arm64 has no such levels and gets the processor of the host; it is for test nodes |
| disks | virtio, qcow2, `cache="none"`, `discard="unmap"`. A disk without room pauses the machine (`error_policy="enospace"`) instead of telling the guest about a broken disk. The seed comes last, raw and read-only, while its file is there |
| interfaces | virtio on the bridge, with the tag of the VLAN. The port has the name the [rules of the network](#the-network) know, so no machine runs beside them. The node gives it no address |
| the rest | a screen without a port of the network, a tablet and a keyboard, a serial console, the channel of the guest agent, random numbers, a memory balloon, a watchdog that resets |
| confinement | the AppArmor or SELinux driver by its name: a libvirt without it refuses the description |

**What a guest sees beyond its level.** `amd-ssbd`, `amd-stibp`, `fsgsbase`, `ibpb`, `invpcid`, `md-clear`, `pcid`,
`rdrand`, `rdseed`, `smap`, `smep`, `spec-ctrl`, `ssbd`, `stibp`, `umip` and `virt-ssbd` are optional: a guest has
those its node has, and a node without them starts the machine too. A guest needs them to protect itself from leaks
through speculation and to change its page tables quickly. The kernel of a guest uses `smep`, `smap` and `umip` to keep
programs out of its memory and its tables, `rdrand` and `rdseed` for random numbers and `fsgsbase` to change threads
quickly. The nodes of a cluster have processors of one model, so a machine that moves while
it runs finds the same features again, as long as microcode, kernel, libvirt and QEMU are the same as well.
Nodes that are updated one after another differ until the last is done, for an update can add a feature and
can take one away. libvirt on a node that lacks one compares the description of the running machine and
refuses before anything is copied.

**No disk leads further.** A qcow2 names its parent in its own header, and a QEMU somebody broke out of may
write any path there. libvirt reads that header at the next start, gives the named file to QEMU and lets it
through the profile, the disk of another machine as well. Two things stand against it: once the machine is
off and nothing can write to its disks, the agent reads the header of each and refuses one with a parent or a
data file before it describes the machine to libvirt, and every disk of a description carries an empty
`<backingStore/>`, with which libvirt looks no further.

libvirt fills a description in, so a text it gives back is not the one it got. The agent puts a version of
its own into `<metadata>`: the epoch, the revision and a digest of the rest. When the answer to a definition
is lost, that version says whether it arrived.

**Who owns the files.** libvirt gives a file to the user of QEMU for the time of a run and remembers whose it
was:

| File | While it runs | After it |
|------|---------------|----------|
| a disk | `libvirt-qemu`, 0640 | root, 0640 |
| `nvram.fd` | `libvirt-qemu`, 0640 | root, 0640 |
| `seed.iso` | `libvirt-qemu`, 0640 | stays with `libvirt-qemu`: libvirt does not give a read-only disk back, since another machine might be using it |

libvirt would make `nvram.fd` itself, and then it has no owner to give it back to. So the agent makes it
from the template libvirt names in its filled-in description, before the first start, and never again.
A node that loses its power in the middle of a run may leave a disk and `nvram.fd` with `libvirt-qemu`; the
next start asks for a regular file with one name and not for its owner, so it does not mind.

#### The power

Every operation takes the epoch, does its number once and holds the lock of its machine. `start`, `resume`,
`reboot` and `reset` need a record that is `owned`; a quarantined machine is `vm.machine.error.epoch` and may
only end, with `shutdown` or `stop`.

`start` goes in this order, and libvirt is asked to change nothing before step 8:

1. a place among the starts of the node;
2. the epoch and the ownership;
3. the state. A machine with a process ends the call here as a success, and nothing below is looked at;
4. the description of the record against the policy of this moment, which may be narrower than it was;
5. the storages by their marks and the header of every disk. It comes after the state, since a QEMU that still
   runs could write another header once the agent has looked;
6. the rules of the network and the options of the bridges, with the function `vm.net.apply` uses. Rules that
   do not stand are `host.error.unavailable`: `vm.net.apply` puts them up, a start does not;
7. AppArmor or SELinux in libvirt, `host.error.unavailable` without them;
8. the description, the UEFI variables, no autostart: after a reboot of the node the panel decides what runs;
9. step 6 once more, right before the start itself: a slow libvirt may take long over steps 7 and 8, and
   something else on the node may have flushed the rules in that time.

**Places.** A start takes one of `starts.at_once` places and keeps it for `starts.pause_seconds` after libvirt
was asked, since a machine that boots loads the disks the most. Without a free place the answer is
`host.error.busy`, before libvirt is asked and without a line in the journal of the numbers. A call that
started nothing gives its place back at once. The places live in the memory of the agent.

**A start that failed.** Only `vm.machine.error.refused` says that the machine did not start: libvirt itself
answered with an error and the machine is off afterwards. After every error the agent looks at the state, for
15 seconds at most:

| libvirt | The machine | The answer |
|---------|-------------|------------|
| whatever it said | has a process | a success |
| answered with an error | is off | `vm.machine.error.refused`, for good |
| did not answer, or was not reached | is off | `host.error.unreachable`: the start may still come, and the repeat under the same number looks again |
| whatever it said | is between the two, or cannot be seen | `host.error.unreachable` |

A machine that is neither off nor running when a start comes is `host.error.busy`. A pause with the reason
`unknown` is one of these, since it is what a start in progress looks like.

`shutdown` and `stop` are done when the machine is off already. After an unclear answer `stop` looks for up to
15 seconds, longer than libvirt gives a stuck process, and passes the error on if the machine is still there.
A `stop` speaks of the moment it looked: while a `start` is `host.error.unreachable` the machine may be off and
still come up later, and a `stop` in between is done for good without a word to libvirt. So the panel repeats
the `start` until its number has a final answer and sends the `stop` after that.
`reset` and `reboot` leave no state behind that tells whether they happened: after a lost answer the repeat
does them again. `resume` of a machine that runs is a success.

#### When the node goes down

Left to itself systemd kills the QEMU of a machine together with its scope, and the guest loses its power. So
`keel-vm-guests.service`, which [`keel vm setup`](13-cluster.md#how-a-server-is-prepared-for-machines) writes and turns
on, goes first and asks the guests. It does nothing while the node is up. Its `ExecStop` is `keel vm shutdown`:

1. it ends at once, without a word to libvirt, when the agent keeps no record of a machine. Otherwise it asks systemd
   whether the node goes down, as `stopping` of the inventory does. When it does not, as at a `systemctl stop` by hand or
   in `uninstall.sh`, the machines run on and the command ends;
2. it presses the power button of every machine that runs and has a record of the agent, of all at once. A machine
   somebody else keeps in libvirt is not touched, and neither is a paused one, whose guest could not answer;
3. it looks once a second which of them still run, asks those that came up in the meantime and repeats a question that
   failed. A guest that still runs is asked again every 30 seconds, since one that was booting misses the button;
4. it ends when none runs, or after 180 seconds for all of them together. What is left is named in the journal, the
   paused ones among it, and loses its power with the node. When libvirt does not answer from the beginning, it gives up after 10 seconds.

The unit is ordered after `keel.service`, `keel-link.service`, `keel-privileged.service`, `libvirtd` and the network, and
systemd stops units the other way round: all of these work until the guests are off, and the panel hears `stopping` in
the meantime. libvirt puts the scope of every machine before `virt-guest-shutdown.target`. The unit wants that target and
comes after it, which keeps systemd from ending a scope until the unit is done.

The volume of a storage is mounted with `nofail`, and nothing of systemd would keep it mounted for the guests. `keel vm
setup` therefore writes the directories of the storages into a drop-in of the unit, `keel-vm-storages.conf`, as
`WantsMountsFor=`: the volumes are unmounted after the unit is done. A storage added to `agent.yaml` by hand is in it after
the next `keel vm setup`. When a volume is missing at the boot, the unit waits until systemd gives its disk up, 90 seconds
by default, and starts without it.

When `agent.yaml` cannot be read, or its section `vm` is not valid, the command says so in the journal and goes on with the
defaults of the section rather than leave the guests without a question.

The unit asks only while it is active. After a `systemctl stop keel-vm-guests` by hand it is inactive, and the guests lose
their power with the node unless `systemctl start keel-vm-guests`, `keel vm setup` or a boot came before. An update of Keel
neither turns the unit on nor writes the drop-in: a node prepared by a version without them needs `keel vm setup` once more.

`libvirt-guests` is not used for it. It asks every machine of libvirt, those of others among them, one after another with
300 seconds for each. A server where it is on for the machines of somebody else keeps it, and then both ask.

#### The seed

A guest made from an image learns who it is from a small disk, the seed. `vm.seed.write` builds it
in memory, an ISO 9660 image with Joliet names and the label `cidata`, and no program of the node
sees the data. It lies beside the first disk of the record, at
`machines/<id>/<set>/seed.iso`, and `keel_vm_agent::ops::seed::path` names it. The image has no date and no
random part, so the same call makes the same bytes.

| File | Holds |
|------|-------|
| `meta-data` | `instance-id`, `local-hostname` and `public-keys`, which go to the user the image signs in with |
| `network-config` | version 2: each interface found by its MAC and named `eth0`, `eth1` and on in the order of the record, its addresses with those of IPv4 first, default routes and resolvers |
| `user-data` | MIME parts in base64: the password of the agent's own `#cloud-config`, then that of the customer. Empty in a sealed seed |

The MACs and the addresses are those of the record. The call names for each address its prefix, gateway
and resolvers, and has to name every address of the record once and no other. The guest asks for no
address and is told to take none from router advertisements; cloud-init has no way to say so to
NetworkManager for an interface without an address of IPv6, which may take one there. A gateway outside every subnet of its interface, as
with `/32` and `/128`, gets `on-link`; a link-local one of IPv6 needs none. With several gateways of one
family the default routes get the metrics 100, 200 and on in the order of the record, so the first
interface is the way out. The seed sets up no policy routing: answers for the address of a second interface
leave by the first one too, where the rules of the network drop them, so that address is not reached from
other subnets. A second interface is meant for an internal network.

The three files are JSON, which is YAML as well. The YAML this repository writes elsewhere leaves
`52:54:00:12:34:56` without quotes, and the reader of the guest takes that for a number in base 60;
in JSON every text is quoted. Before that each field is held to its form: a host name to letters,
digits, dots and hyphens, 64 at most; a key to one line of at most 4096 bytes with a known kind and a
whole body, without options; the password to a hash of the kind `$6$`; what the customer wrote to 64 KiB
with `#cloud-config` as its first line. The boundary between the parts has characters base64 does not
have, so no data ends a part. Both parts are merged by the guest, and where they name the same key
the customer's wins. A refusal is `host.error.args` with the name of the field and never its value.

**Sealed.** Once the machine has run for 15 minutes without a break (`seal_after_seconds`,
[05-modules.md](05-modules.md)), the panel writes the seed again with `sealed: true`: the same
`instance-id`, name and network without keys, password and user data. The id has to stay, since a new
one makes the guest set itself up again. A sealed call with secrets is refused, and so is one that is
not sealed and does not say `secrets`, if only as empty lists.

A guest reads the seed at every boot, and a sealed one takes the settings of the customer away again:

- The name stays what it is: `user-data` of a sealed seed is `preserve_hostname: true`. Without it a guest
  the customer named with `hostname` would get the name of `meta-data` back. The one exception is a boot
  after cloud-init dropped its cache, as it does when the guest gets another version of Python.
- `bootcmd` runs at each boot from the seed with the secrets and at none after it. A reboot inside the
  guest does not end QEMU, which goes on reading the seed it opened, so such a boot runs it again.
- What the customer turned off comes back on if cloud-init does it at every boot: `growpart` is one.

**The file** is written with owner root and mode 0640. When the machine starts, libvirt gives the file,
a disk that is only read, to the user of QEMU, and does not take it back when the machine stops.
Every machine of the node runs as that user, so until the seed is sealed only the AppArmor or SELinux
profile of each machine keeps it from the others. That is accepted: the sealed seed is a new file of
root, and a node whose libvirt has neither AppArmor nor SELinux counts as broken.

The storage has to be [prepared](#the-storage-and-the-disks): one without its mark may be a volume that is
not mounted, the secrets would land on the disk of the system, and the answer is `host.error.io`. The
folder `machines/<id>/<set>/` has to be there: the first disk of the machine is made before the seed and
brings it. Without it the answer is `host.error.not_found` and nothing is made. A folder that is a link, belongs
to somebody else or may be written by others is `host.error.io`.

A seed is always written beside its place as `.seed.iso.tmp` with mode 0600 and renamed, so a running
machine keeps the seed it opened, secrets included, until its QEMU ends. What a power cut leaves of the
temporary file goes with the next write, sealed or not. `vm.machine.forget` removes both names before the
record, and `vm.disk.trash` before the folder goes to the trash.

#### The storage and the disks

A storage is a volume of XFS mounted at the directory the policy names. The administrator mounts it, and
the panel asks for `vm.storage.prepare` when the storage is added to a cluster, and once more after each start of
the node while it is not prepared. It never asks by itself for a storage that was prepared before: its volume is
probably not mounted, another one may lie there, and only the administrator can tell
([05-modules.md](05-modules.md#keelvm)):

| In the storage | Mode | Holds |
|----------------|------|-------|
| `machines/<id>/<set>/` | 0711, both levels | a [set of the files](14-backups.md#sets-of-files) of a machine: its disks, `<disk id>.qcow2`, and beside the first one its seed and its UEFI variables |
| `machines/<id>/set.json` | 0600 | the set the machine runs with, for the day its record is lost |
| `images/` | 0711 | the [images](#the-images), `<digest>.qcow2`, mode 0444 |
| `work/<number>/` | 0700 | what the operation with this number has not finished: the draft of a disk, a [set of files](14-backups.md#sets-of-files) that is not in use yet, or the files of the work on an image |
| `trash/<id>-<number>/` | 0700 | the folder of a machine with its sets, or one disk of it, as the operation with this number took it away |
| `.keel-reserve` | 0600 | 4 MiB of nothing, which the trash takes from when the volume has no room |
| `.keel-storage` | 0600 | the mark: the name the storage has in the policy |

A storage is a volume of its own: on the volume of `/` the disks of customers would fill the system, and
`prepare` refuses it with `host.error.io`. QEMU runs as another user than root, so the directory of the
storage and each one above it have to let others pass, 0711 or 0755. `prepare` refuses the first one that
does not with `host.error.io` and its name, otherwise the disks would be made and no machine would start.

The mark is written last, after the agent saw all that, that the directory is root's and closed to the writes
of others, that the file system is XFS, and that a file of `work/` can be cloned. **Without the mark nothing
in the storage is read or written.** A volume that is not mounted leaves an empty directory of the system
behind: disks made there would fill the system, and a removal would find nothing and call it a success.
Every operation on disks, images and seeds opens the storage by its mark first, and the answer without one is
`host.error.io`, "the storage is not mounted or not prepared", which is not final. A mark with another name
is refused the same way: two volumes were mounted in each other's place. A second `prepare` changes
nothing. One that meets a volume with something on it and no mark refuses with `host.error.exists` and
names what is in the way; `lost+found` and the empty directories of a `prepare` that was cut short are not.
A volume that is not XFS or does not clone is `vm.disk.error.clones`. The agent never copies a disk instead
of cloning it.

No path is taken from the panel. A storage is a name of the policy, for a disk the one its record has, a disk is
an id of the record or of a set that is being made, an image is its [digest](#the-images). Every directory and file on the way is opened from
the one above it, and a link and another volume mounted inside the storage are `host.error.io`. So is a second
name of a disk or an image when a disk is made or grown; the trash takes a disk all the same, or its machine
could never be deleted, and the second name, which only root gives, keeps the data past the 24 hours. An image
is taken from the storage of the disk alone, since a clone does not leave its volume. One that is not there is
`host.error.io` too: it can be brought again, and the number of the call is not used up.

A quarantined machine may belong to another node, so its disks are neither made nor grown:
`vm.machine.error.epoch`, as for a `put` under the epoch of the quarantine. They do go to the trash, and they
are counted.

**Making a disk.** `from` is `{ "image": { "digest": … } }` or `"empty"`, and `sizeMib` is the size the record
gives the disk, `host.error.args` otherwise.

| Step | What a power cut before the next one leaves |
|------|---------------------------------------------|
| `work/<number>/` with `origin.json`: the machine, the disk, the boot, and the inode, size and times of the source | a directory without a disk |
| `disk.qcow2` beside it, mode 0600, cloned from the image | a draft |
| mode 0666, and a [job](#jobs) runs `qemu-img resize`, or `create` for a disk of nothing, on `/proc/self/fd/3` | a draft and a job |
| the header is read again, mode 0640 with owner root, the file is synced | a finished draft |
| `machines/<id>/set.json` names the set of the record | the draft, and a storage that knows the set |
| the file is renamed into `machines/<id>/<set>/`, the set the record names, never over another one, and the directories are synced | the disk and an empty draft |
| the job is forgotten, `work/<number>/` is removed | the disk |

A repeat asks for the job of the number first. One that ended well in this boot, from the same source, is
taken over; anything else is thrown away and begun from the clone. A disk that is there with the size asked
for is a success, so a second number does not make a second one; with another size it is `host.error.exists`.
The mode 0666 is what lets the temporary user of the job open its descriptor again, and it exists inside
`work/` alone, which nobody but root enters. The agent waits 3 seconds for the job, then answers
`host.error.busy`, and a repeat of the number waits for the same job. An operation that failed for another
reason removes its draft before it answers, so a volume without room keeps neither a draft nor a job.

Of a disk the agent reads the first 104 bytes, the header of qcow2, in its own code. A disk with a parent, a
file of data beside it, encryption or an unknown feature is not taken: QEMU that somebody broke out of
writes the header of its own disk, and a parent there would name any file of the node. This guards the
operations on disks and nothing else. At the start of a machine libvirt reads the header by itself, follows
the parent and opens that file to the guest, so the description of a machine has to stop it: every `<disk>`
carries an empty `<backingStore/>`.

**Growing a disk.** A disk of the size asked for is a success, a bigger one is `vm.disk.error.shrink`.

- *The machine runs.* The agent looks in the description libvirt runs it with for the disk with this file,
  takes its target from there and asks libvirt to grow it. When the answer is lost the header decides:
  it has the new size, or the error stands and the repeat reads the header before it asks again. A machine
  that was powered off in the meantime is `host.error.busy`, and the repeat takes the other way.
- *The machine is off.* The disk is cloned to `work/`, grown there as above and renamed over the old one, so
  a power cut leaves the one or the other, each whole. QEMU keeps locks on the bytes 100 to 263 of a disk it
  has open; the agent takes these for the time of the operation. A disk it cannot lock is `host.error.busy`,
  and a machine somebody starts past the agent meanwhile fails to open the disk. Between two calls the lock
  is gone and the machine may have run, so `origin.json` is compared before the rename: a disk that was
  written since is cloned anew. The kernel stamps a file with the time of its last tick, and two writes in
  one tick look the same, so a disk written less than 50 ms ago is left to rest before its times are noted.

**The trash.** `vm.disk.trash` refuses a machine that is not off with `host.error.exists` and one whose disk a
process still has open, in whatever set and storage, with `host.error.busy`, before anything is changed. It
cancels the jobs of the machine and removes its drafts, removes the seeds, and renames the folder. A folder that
is not there is a success. There is no way back but by hand.

With `disk` in the call one disk goes and nothing else, which is how a machine gets a new system disk: the
jobs and the drafts of this disk, then the disk itself, renamed into a folder of the trash made for it. The
seed, the other disks and the record stay. The disk is looked for by its id in every storage when the record
does not name it any more, in the set of the record as ever.

A machine without a record has nothing to say which storages were its own. So `vm.disk.trash` needs all of
them to open, or its answer is `host.error.io`; a folder of the machine in one of them is left alone,
`host.error.not_found`, and only when there is none anywhere the call is a success. `vm.machine.forget` opens
no storage for such a machine and is a success: what it left there is for a person to find.

**A storage that is lost.** While the policy names a storage the agent cannot open, a machine with a disk there
is neither thrown away nor forgotten, `host.error.io`: the volume may be mounted again in a minute. One that
died would keep its machines for good that way. Only root of the node takes a storage out of the policy, and
that is its word that the volume is lost. From then on `vm.disk.trash`, of a machine or of one disk, and
`vm.machine.forget` pass the storage over with a warning in the journal of the agent: nothing is left to
remove there, and the call is a success. What does lie on such a volume stays on it, a seed with its secrets
too, so one that still works is emptied of its machines first or wiped by hand.

The 24 hours count from the clock of the node to the time of the folder, and nothing the panel sends makes
them shorter. The clock itself does: one that jumps ahead, as after a boot with an empty battery before the
time is synchronized, makes a folder thrown away minutes ago look a day old, and the next call removes it.
One that is set back keeps the trash for longer. The agent does not notice either, so the clock of a node has
to be right before the agent is asked for anything.

What is older than 24 hours goes when `vm.disk.create`, `grow`, `trash` or `usage` is called, whichever comes
first; the first three also move the [retired sets](14-backups.md#sets-of-files) of their machine there. The
agent has no clock of its own to wake it, so a node nobody asks keeps its trash. One call removes
for half a second at most, and a big folder goes piece by piece as `.going-…`. A folder inside it, as each
set is, becomes one of these itself, `.going-<machine>-nested-<id>`, so `usage` still counts it for its machine,
and goes in the same call while there is time. A folder with another kind of name is somebody else's and
stays. One call at a time is at work on the trash of a storage: another one skips the cleaning, and waits 3
seconds with what it brings, then answers `host.error.busy`.

On a volume without room XFS refuses even to rename a folder when the directory it goes to needs one more
block, and then neither the trash would be emptied nor a machine deleted. So the trash shortens
`.keel-reserve` by 1 MiB and tries again, up to four times. The reserve is filled up again by the next call
that finds 64 MiB free. It is in none of the sums of `usage`, only `freeMib` is less by it.

`vm.disk.usage` adds up the blocks of the files. Blocks a clone shares with its image count for both, so the
sum may be more than the volume holds, and `freeMib` is the number to trust. The trash is a part of
`usedMib`. A machine counts with all its folders, a set or anything else, down to two levels below its own. A
count that took longer than 3 seconds, or met what it could not read or a folder deeper than that, says
`whole: false`.

#### What holds a node

KeelVM contributes an [AgentHold](13-cluster.md#agenthold-why-a-node-is-busy): a server is not enrolled as a
node, and does not pass for empty, while it still has machines. The answer comes from the files of the node
alone. Libvirt is not asked, nothing is started and nothing is changed.

| Holds | Does not hold |
|-------|---------------|
| every record of a machine, one that cannot be read included | the epochs of machines that were forgotten |
| any file in the folder of a machine in a storage of the policy, or in its trash, with or without a record | an empty folder, or one with `set.json` alone |
| an operation in the journal that has no end, for seven days from its start, or an entry that cannot be read | operations that are done or refused for good, older ones, and those on images and works (`vm.image.*`, `vm.job.*`) |
| a state, a storage or a section of `vm` that cannot be read, and a class that is not granted | images, the works on them, drafts, and a storage without machines |

The reasons give the number of the machines and the ids of the first five. Folders of machines that cannot be
read are one reason for each storage, with the first error. A storage that does not open is a
reason too: a volume that is not mounted looks empty. Only on a server without a `state` is a storage that is
absent, or that is empty and has no mark, taken for one that is still to be prepared, so that a new server
with its storages in the policy can be enrolled. When such a volume is lost for good, root takes the storage
out of the policy.

Without a section of `vm` the agent looks at the default `state`, and a server that has none is not held. No
storage has a default place, so a disk without a record is not found then. Neither is a machine that only
libvirt knows, one made by hand for example. The trash holds a node until something empties it. An
operation that never ended holds it for seven days, and the reason says until when: its machine, record and
disks hold the node by themselves. An entry that cannot be read holds until it goes.

#### The network

The node holds a guest to its MAC and its addresses, whatever the guest does. The rules are a table of
nftables, `bridge keel_vm`; the agent reads and writes no other, and an `accept` in another table does
not undo a `drop` in this one. The bridges, their ports to the outside and their VLANs are the work of
the administrator. The agent sets one bit in one option of a bridge, `group_fwd_mask`, and puts a port of
its own there for the second a question takes.

Three operations take the id of a machine and its epoch and nothing else: the MACs, the addresses, the
bridges and the VLANs are those of the record, checked again against the policy. `vm.net.apply` comes
before every start, since the table is gone after a reboot of the node. Every call of `vm.net.apply` looks at
the record, the policy and the bridges, a repeat with the number of a call that is done among them; such a
repeat then looks whether the rules still stand and puts them up when they do not. The rules only forbid, so
they go up even when a bridge is not fit for the machine, and the call answers for the bridge after that: one
that is not there, or does not filter although the machine has a VLAN, is `host.error.unavailable`. Rules
`nft` does not take are `host.error.io`. Neither is kept under the number: once the node is mended, the same
call goes through.

`vm.net.drop` comes after the machine is off, and one that is not is `host.error.exists`. A machine the node
has no record of loses its rules just the same, so the call may come after `vm.machine.forget` too; with a
record, an epoch older than that of the record is refused.

The interface of a machine on the node is called `keel`, the last ten characters of the id in
lowercase and the place of the interface in the record as one hexadecimal digit, 15 characters in all;
`keel_vm_agent::firewall::interface_name` says it. The description for libvirt has to name exactly this
one: the rules know a port by its name, and a port called anything else passes everything. Every
interface has five chains of its own, reached by its name through a map. An interface whose name begins
with `keel` and that has no rules passes nothing in either direction.

| Chain | When | What it does |
|-------|------|--------------|
| `<interface>-guard` | from the common chain `guarding`, after its rule about first fragments described below | drops what comes from another bridge or another MAC, what is not ARP, IPv4 or IPv6, a frame with a tag of its own among them, the answers of a DHCP server, router advertisements and redirects of IPv4 and mail to port 25, then what the next chain does not know |
| `<interface>-own` | from the chain before | lets through ARP with the MAC and the address of the guest inside, IPv4 from its addresses, and the questions of IPv6 that name no sender; hands on IPv6 from its addresses and drops the rest |
| `<interface>-self` | from the chain before, for IPv6 | lets through neighbour discovery about the addresses of the guest, and what the common chain `speaking` lets through. The rest is dropped: router advertisements, redirects, neighbour discovery in fragments or behind other headers |
| `<interface>-out` | after both | the place of the rules of the customer, then the rule for the rest |
| `<interface>-in` | the last on the way to the guest | drops what is not for the MAC of the guest, for everyone or for the groups its addresses of IPv6 are asked in, what is of a family the guest has no address of, and in the common chain `rerouting` what could lead the guest elsewhere: router advertisements and redirects; then the place of the rules of the customer and the rule for the rest |

Of a packet of IPv6 cut into fragments between two of its headers, the first fragment does not say what it
carries, and it can lie about it: `nft` follows the headers to the end of the frame, a receiver only to the
end the length in the packet names, so what lies between the two is read by the rules alone. A first
fragment therefore passes only when TCP, UDP, ICMPv6, ESP, GRE or SCTP begins right behind its fragment
header. Neither `nft` nor a receiver looks for another header of IPv6 behind these, and a receiver takes the
protocol of the packet from the first fragment, whatever the others name. Otherwise a neighbour or somebody
outside could get a router advertisement past the rules, and a guest that puts the packet together hands it to
a program that reads it by itself, as systemd-networkd does; mail and the answers of a DHCPv6 server would
leave a guest the same way. Fragments of any other protocol are lost by this, IPv4 or IPv6 inside IPv6 among
them, and so are those with options behind the fragment header; whole packets pass. The fragments after the
first pass too, since without the first they are nothing.

This rule stands once for everything that comes from the guests: it is the first of the common chain
`guarding`, which every frame of a guest goes through before the chains of its interface, but for those the
bridge does not forward, and `unforwarded` drops these. In the chains of the interface it would have to stand
on every way through them, since two interfaces can make one packet together: a report of a group may name
the link-local address of a neighbour, so a first fragment that looks like one could leave through one
interface and the rest, a router advertisement of that neighbour, through the other. For what goes to a guest
the rule stands in `rerouting`.

A packet cut into fragments has its ports, or the type of its ICMP, in the first fragment alone, but `nft`
reads them in the later ones too. In IPv4 it finds data there: a datagram whose second fragment begins with
`00 43` would be lost, and lost again every time it is repeated, and a long `ping` filled with `05` the same
way. In IPv6 it takes the last 16 bits of the flow label for the port a packet goes to: a flow of UDP whose
label ends with `0044` would lose every datagram that has to be cut. So a fragment with an offset goes from
`<interface>-guard` straight on to `<interface>-own`, past the rules about ports and types, and `rerouting`
lets it through. The bridge, the MAC, the VLAN and the address have to be right as in any other packet. It
brings nothing past those rules: it begins 8 bytes into the data at the least, behind the ports and the
type, and every fragment without an offset meets them all.

The customer has no rules yet, and both rules for the rest accept. Nothing here asks for the tracking of
connections: it would track all the traffic of the bridges in one table of the node, which a single guest
can fill, and it drops an IPv6 fragment that is alone in its packet. Another table of the node may turn it
on, and the order holds then too: the tracking puts fragments together at the priority -200, the guard
stands at -350, so a fragment with the address of a neighbour is gone before it could end up in a packet
of that neighbour.

A guest with an address of IPv6 also has the link-local one made of its MAC (EUI-64) and no other. A
system that makes up its own, as Windows and NetworkManager do, keeps the addresses of the record and
loses the link-local one: it can neither ask from it whether a neighbour is still there (NUD) nor answer
for it. It cannot be let through, since nothing tells a made-up address from that of the gateway, and a guest that
calls itself by the link-local address of the gateway takes the traffic of its neighbours. Only the reports
of groups (MLD) pass from any link-local address: nobody keeps their sender as a neighbour, and without
them a bridge that sends a group only where it was reported (`mcast_snooping`) keeps from the guest the
questions about its addresses.

A guest without an address of IPv6 says and hears nothing in it, whatever MAC the frame is for, and an
interface without any address passes nothing at all. No router advertisement and no redirect of either
family (in IPv4 the types 9 and 5 of ICMP) reaches a guest: the panel gives a machine its addresses and its
gateway, and a neighbour outside the node could give it another one. None leaves a guest either, or the node
and the hosts that have no such rules could take a route through it. One under an authentication header (AH)
does pass to a guest, and in IPv4 from it too, and whoever has agreed on no key with its sender drops it. The
rest of ICMP in IPv4 passes both ways, with all that `ping` and `traceroute` wait for. A guest asks for no
address, so `0.0.0.0` is let through only in the ARP question whether its own address is free. IGMP does not
pass, and neither does IPv6 of a guest under AH, which neighbour discovery could hide behind.

One machine is changed by one transaction of `nft`, fed through its input, so there is no moment with
half of the rules. Every chain ends with a rule that carries a mark: the machine, the epoch and a digest of the
chain. The rules stand when the table has every chain with its mark, its hook and its number of rules, the
maps lead to them and nothing of the machine is left over; otherwise they are put up again.

The chains common to all machines cut off every interface that has no rules. So when they do not stand, as
after a loss of the table, the transaction that puts them up brings the rules of every machine the node has a
record of, whichever machine was asked for. A machine whose record is damaged, or whose bridge the policy no
longer offers, is named in the journal and passes nothing. A table with the flag `dormant` filters nothing: it
counts as lost, and is deleted and put up again in one transaction.

`nft` reads the whole table whatever it is asked for, and the kernel looks through all the unnamed sets
(`{ … }`) of a table to find one, so the time grows with the square of their number. The rules of one
interface therefore have three of them at most, and say the rest with a rule for each value. Checked with
1000 interfaces on a node: a reading took a second, putting up the rules of all of them two, and putting them
up over those that stand, as the first call after an update of the agent with other common rules does, from 6
to 11. The agent gives a reading 5 seconds and a change 30, then the call is `host.error.timeout`. A call
reads three times at most around one change, so `vm.net.apply` and `vm.net.drop` have 50 seconds, less than
the 60 the panel waits.

**The bridge.** A frame to `01:80:c2:00:00:0e` the kernel gives to the node before any rule sees it: it
learns the sender and takes what is inside as if it had come to the interface of the machine. With a
router advertisement in such a frame a guest gives the node a default route, and it reaches the services of
the node under any address. `vm.net.apply` therefore adds the bit `0x4000` to `group_fwd_mask` of the
bridges of the machine, keeps the other bits, reads the option again and logs the change. The frame then
goes the way of all others: `guarding` and `<interface>-guard` see it first, and the chain `unforwarded`
drops what would go to the node. The bridge learns nothing from a frame the guard drops. The option is
looked at in every `vm.net.apply`, whether the rules stand or not.

This has a price for LLDP, which uses that address. The bridge now passes it from each port to the others,
so the switches behind two ports of one bridge see each other through the node; `<interface>-in` keeps it
from the guests. And a program of the node that listens on a port of the bridge for the protocol of LLDP
alone hears it no more; one that listens for all frames still does.

With a spanning tree the kernel treats `01:80:c2:00:00:00` in the same way, and a guest could take part in
the tree, so a bridge that runs one is refused with `host.error.unavailable` and the command that turns it
off.

**The question.** `vm.net.check` asks three times in a second for each address, with ARP or with the
duplicate address detection of IPv6, naming no address of its own. An answer from a MAC of the machine
itself does not count. `vm.address.error.busy` names the address alone, and the MAC that answered goes to
the journal of the agent. The call holds the lock of the machine, so no start begins in the middle of it.

For the time of a call the bridge has one more port for each network of the machine and each MAC the
question comes from: `vmprobe` and eight random hexadecimal digits, one end of a veth pair, a member of the
VLAN of the machine alone. The other end is in a network namespace that lives as long as the thread that asks. So
the question hears no other VLAN, the bridge needs no membership of its own, and when the agent is killed
the kernel takes the pair away with the namespace. The pair has no address, IPv6 is off on both ends, the
MTU is that of the bridge, and the MAC of the port begins with `fe:ff`: a bridge takes the lowest MAC and
the lowest MTU of its ports, and those of the node must not move because of a question. The rules for
`keel*` do not cover this port, and nothing has to: no guest reaches it from inside, only the agent
writes to it, and it reads nothing but answers for the addresses it asked about.

When libvirt says that the machine is not active on the node, the question comes from the MAC of the
interface the address is meant for, so a switch that admits known MACs or a number of them lets it
through. While the machine runs or is paused, and when libvirt does not answer, it comes from a random local
MAC, since the switches would send the frames of the machine to where its own MAC was seen last. The agent
does not see the other nodes. Whoever calls `vm.net.check` has to know that the machine runs on none of
them, or its frames go astray until it speaks again.

A bridge that keeps a new port waiting is `host.error.unavailable` and not a free address. A machine whose
firewall answers nobody is not found this way, nor is one behind a table that keeps the port out. A
gateway that answers for its whole network (proxy ARP, proxy ND) makes every address of it look taken.

What is left to the administrator besides `vlan_filtering` and `vlan_default_pvid`, for as long as machines run:

- Nothing clears the rules of the node. The configuration Debian ships for nftables begins with
  `flush ruleset`, and with it a restart of `nftables.service` leaves all machines without rules until the
  next `vm.net.apply` of any of them.
- No bridge is deleted and made again, and none gets a spanning tree. A new bridge begins with
  `group_fwd_mask` 0, so the node takes the frames to `01:80:c2:00:00:0e` from the guests again until the next
  `vm.net.apply` of a machine on that bridge. With a spanning tree it takes those to `01:80:c2:00:00:00`, and
  `vm.net.apply` refuses the bridge but does not turn the tree off.

Nothing on the node watches for either, and `vm.host.probe` and `vm.host.inventory` do not show them.
Whoever compares the node with the panel therefore calls `vm.net.apply` for every machine that runs, each
time. One number serves for all these calls of a machine and an epoch, so they add nothing to what the node
remembers. A new epoch needs a new number: under the old one the call is `host.error.exists`.

#### The images

A machine is made from an image, `images/<digest>.qcow2` in its storage. The digest is that of the file as its
publisher offers it, so the name says where the image came from, not what the converted file sums up to.
The file is root's and never changes. Some publishers offer a SHA-256 and others a SHA-512, so a digest has 64
or 128 hexadecimal digits in lowercase and its length names the algorithm; anything else is `host.error.args`,
and a file of `images/` with another name is no image. One file under two digests is two images.

An image is a file somebody else made, and a program that reads qcow2 has a long history of holes. **Root
never reads the source.** Every step is a [job](#jobs) under a temporary user without a network, who gets
the files as descriptors, has limits of memory, time, processes and file size, and may write one file:

| Step | What runs | Reads | Writes | Ends after |
|------|-----------|-------|--------|------------|
| `image-fetch` | `curl`, the only one with a network, and that is the named addresses alone | nothing | `source` | 2 hours |
| `image-digest` | `sha256sum` or `sha512sum`, both of `coreutils` and under the same limits | `source` | `digest` | 2 hours |
| `image-inspect` | `qemu-img info` | `source` | `report` | 1 minute |
| `image-convert` | `qemu-img convert` to qcow2 | `source` | `result` | 2 hours |

The number of the `image-fetch` names the **work**. Its files lie in `work/<number>/` of the storage. `qemu-img`
opens a file anew instead of taking the descriptor as it is, so the source gets the mode 0444 before the
inspection and the result is made with 0666; nobody but root gets to them through the directory. Each step
has one job in a work, named after the work and the step, so a repeat under the same number or another one
finds the job that is there. A `lost` one, whose agent ended between writing it down and starting it, is
started anew by the repeat, unless the node was started anew.

A job says nothing to the panel by itself. **The next call judges the last job**: `image-digest` that the
download ended well, `image-inspect` that the sum is the one asked for, `image-convert` that the report
speaks for the image, and `vm.image.publish` that the conversion ended well. While the last job runs the
answer is `host.error.busy`. A refusal ends the work: it is written down, the files are removed, and every
later call for the work gets the same answer. Another attempt is a new work. The conversion of an image
goes on while the agent is stopped, and the agent finds it again.

| Key | The image or the server |
|-----|-------------------------|
| `vm.image.error.fetch` | the server is not reached, is slower than 10 KiB a second for a minute, has no valid certificate, answers with an error, sends the node elsewhere or breaks off |
| `vm.image.error.size` | the file is over `images.size_mib`, or the disk over `limits.disk_mib` |
| `vm.image.error.room` | the storage has no room, at whichever step, or the file is over the share of it one image may take |
| `vm.image.error.digest` | the file sums up to something else |
| `vm.image.error.format` | the file is of another format than named |
| `vm.image.error.parent` | the image needs another file as its parent |
| `vm.image.error.data_file` | the image keeps its data in another file, whichever it names |
| `vm.image.error.encrypted` | the image is encrypted |
| `vm.image.error.damaged` | `qemu-img` cannot read the image, or the result is not what the node takes |
| `vm.image.error.interrupted` | the work was cancelled, its job was stopped or lost, or the node was started anew |

Where the fault is the node's own, the work ends with `host.error.unavailable`: a job cannot be started, or it
misses a program, the root certificates, the request for `curl` or the memory for it.

**The address.** The panel looks the name up and follows the redirects; the node gets the last URL and the
addresses, and checks both again, since the panel may be in the wrong hands. Both go by one rule, `fetch::allowed`:
the panel applies it before every connection, to every address of every host on the way, and follows five
redirects at most; the node adds its own addresses to it. Each has a list of its own of networks that are let in
although they are not public, `networks` of the section `vm_image` for the panel and `images.networks` of the policy
for the node, and an image from such a network needs both. The URL is `https://`, the name of a
host whose last label begins with a letter, no port but 443 and a path. The node looks no name up: `curl` gets
the addresses with `--resolve`, and the kernel lets the job reach those and no other, so a name that
changes its address in between changes nothing. It follows no redirect and asks no proxy. An address
has to be public. Private, shared, link-local and reserved ones, those that carry an IPv4 address inside
IPv6, the metadata services of the clouds and those of the interfaces of the node itself are
`host.error.policy`. `images.networks` lets private ones and those of the node in. Loopback, multicast, the
unspecified address and `::ffff:0:0/96` are refused whatever the policy says. A URL may carry a signature, so
it reaches `curl` as a credential and is in no argument, record, error or line of the journal of the agent.

**The formats** are `qcow2` and `raw`. The caller names one and `qemu-img` gets it named, since a raw disk that
begins like a qcow2 image would otherwise be read as one. The job compares it with the first bytes of the file:
a file that begins like qcow2 is not taken as `raw` either, so one digest has one meaning.

**The report** is the one thing the agent reads that was made from the source. It is JSON of at most 64 KiB, and
an image with a parent, a data file or encryption is refused on its word, as is one that is marked as damaged
or whose disk is too big. A `qemu-img` somebody took over from inside the image can lie there, so the word is
not trusted alone: the conversion is told to look for no parent and opens nothing that is not readable by every
user of the node, and before the result gets its name the agent reads the first 4 KiB of it with code of its own.
It takes version 3 without a parent, encryption, snapshots, a feature that has to be understood or
an extension other than the table of the names of the features. The result is root's and has the mode 0444 by
then, so what was checked is what is published.

**The room.** One file, a source or a result, takes at most a fifth of what is free when its job starts, and
at most `images.size_mib`. The files of a work lie there until it ends, whether a job of it runs or not, so
a node keeps at most four works that did not end, and the `image-fetch` that would begin the fifth is
`host.error.busy`. The draft of a disk takes none of the four places and waits for none. The room is measured
and not set aside, so four works at once may take nearly all of it on a storage that is small for its
images. A work ends when its image is published, when it is refused and when it is cancelled. One whose job
failed keeps its place until the next call judges the job, one the panel lost sight of until it is cancelled
or seven days old, and `vm.job.list` names them.

**What is left behind.** The record of a work is written before its directory is made, and its end before
its files are removed, so the files of a work always have a record that leads to them. After a power
cut nothing says what of the files reached the disk, so a work does not outlive a boot: the next call
answers `vm.image.error.interrupted`, unless the image has its name already. Each `image-fetch` first removes what
at most 16 ended works left, cancels those nobody asked about for seven days and forgets the ended ones of that age.
A cancel that comes before its work is kept too, and the work does not begin.
A record that cannot be read stops its work with `host.error.io` and no other; `vm.job.cancel` removes its files.
Works and the drafts of disks lie side by side in `work/`, and neither cleaning touches the other: a work is
found by its record, a draft by its `origin.json`.

The changes to images are done one after another on a node. Two works on the same digest publish one image: the
second finds it there, stops its own conversion if that still runs, and tidies up. An image may be dropped while
a disk is made from it, since the clone has the file open.

The node keeps an image until it is dropped and does not judge whether anybody needs it. A volume that was away
while its image was deleted comes back with the file; the panel finds it in `vm.image.list` and drops it a day later
([05-modules.md](05-modules.md)).

## Audit

Every operation — accepted or refused — is written to journald with the `actor` and the
`request_id` carried in the request. The kernel's `audit` module records the function call on its
side with the same request id ([05-modules.md](05-modules.md)), so the two trails join on
`request_id`: the audit table says who called `dns.zone.edit`, the journal says which files the
agent touched for it and whether the validation passed. One operation is left out while it goes well:
`host.panel.seen`, which comes every ten seconds; it is written when it revokes the node or takes a
revocation back ([13-cluster.md](13-cluster.md#operations-of-the-agent-itself)). The frame fields that reach every record
— the operation, the actor, the request id and the product — are capped at 1024 bytes each, and
so is the detail a record carries.

A software job leaves two records. The first is that of `host.software.install` or `remove` itself
and carries `program`, `modules` and `job` beside the usual fields; the record of a preview names its
`program` as well. The second is written when the job ends, by the worker, or by the agent for a job that
was interrupted, with the same actor and `request_id`, the outcome `software_done` or the key of the
error, and the time the job took.

The stderr of a plugin process is a pipe the agent reads, never a descriptor it shares: each
line becomes a record `plugin output` of its own with the fields `plugin`, `pid`, `cut` and
`stderr`, the text escaped inside the field, so it can neither pass for an operation record nor
splice into one. A line is cut at 4096 bytes, a plugin shows at most 64 lines a second across its
processes, and the rest is counted into one `plugin output dropped` record with the number, so a
noisy plugin cannot exhaust the journal's rate limit of the privileged unit.

## Impersonation

The agent never changes its uid inside the tokio process. An operation "as uid X" is a re-exec of
the same binary through the internal subcommand `agent-exec --uid`, which calls `setresuid` in
`pre_exec`, before the target executes. `setfsuid` and `spawn_blocking` as means of running
something under another identity are forbidden by a rule that is enforced with a test.

The rationale is the runtime: an asynchronous multi-threaded process has no safe notion of "this
thread is now another user", and any per-thread credential trick leaks across the worker pool. A
fresh process is the only unit of identity that the kernel of the operating system guarantees.
Impersonation is allowed only for uids in the range allotted to the installation, and only for an
account whose primary group lies in that range too; a lookup that answers another uid than the
one asked is refused. The re-exec clears the environment, gives the program the fixed `PATH`,
`LC_ALL=C` and the account's `HOME`, `USER` and `LOGNAME`, and starts it in `/`, and it changes
credentials before the multi-threaded runtime is built. A process the agent starts under the uid of
an account gets no open file of the agent but the channel it is spoken to through, and for
`host.home.write` the staged source, open for reading alone.

The clients of the PostgreSQL cluster run as `keel-panel-pg` and `nobody`, system users outside the
range that `agent-exec` refuses. The agent starts them through `setpriv` with `--no-new-privs`, in a
fresh process as well; both names are constants of the agent, and no request chooses between them.

nginx does not check the part of a path named in `from`, so `from` has to end where the customer can
no longer replace anything. That is the home: it lies in a directory that belongs to root and that
nobody else may write to, so the account can change the mode of its home but not put a link in its
place. The installer makes that directory so; the agent checks it only where the section of the
product has `names: bare`, before it makes a home there, and on a strict host nothing checks it again. Every level below it, the
document root itself among them, is checked: a link is followed only when its owner owns the target.
`from=$document_root` would let a customer put a link to another home in the place of the root, and
nginx, which passes through every home, would serve the files there. The challenge location lies
outside the homes, in a directory of root, and switches the check off for itself; `try_files` of nginx
makes the same check before a request goes to the pool. The overrides of the configuration editor
cannot undo it, since `root`, `alias` and `disable_symlinks` are not among the directives they admit.

The owner of the link counts, not who may read the target. A document root, or a directory above it,
that is a link of another owner than its target, as `ln -s` run by root makes it, answers 403 or 404
from the first start with this template on, though it was served before; the link made again as the
hosting user opens the site. A `chown` by root is not the way: the directories above the link belong to
the customer, so its path may lead elsewhere by the time the command runs.

At every start, once the block of a site is written, `hosting-web` compares the owners on every
level from the home to the document root as nginx does, from the process of the panel, and reports
the first link nginx does not follow. The problem is `hosting.site.link`, with the hosting user to
make the link again as, when the target belongs to the owner of the home, and
`hosting.site.link_foreign` when it does not: such a site needs a directory of its own user. When a
link does not belong to the owner of the home and the panel may not see its target, as below `/home`
and `/root`, which `keel.service` hides, `hosting.site.link_unseen` asks to open the site and check
it. It does the same for any link whose target the account itself may not see when the agent looks
for the panel, as described below. All three are critical and for the admins alone. A suspended site
is looked at as well and reported once it is resumed. A site that forwards, a directory that is not
there and a link to nowhere are not reported.

A home the agent makes for `names: bare` has mode 0710, and the panel may not search it. Where its own
look is refused, the panel asks the agent with `host.home.way { user, root }`, which needs no grant
beyond the one for the homes. The same comparison then runs in `keel agent-home` as the account, so it
learns nothing the account could not. The answer is `{ way }`, `open`, `hidden` or `refused`, and with
`refused` the `path`, the part of the root that ends at the link, and the `target`, `own`, `foreign` or
`unseen`. The agent checks that `path` is such a part, since the account may tamper with a process of
its own, and passes on neither the target of a link nor an error of the look.

A look is killed after 2 seconds and the call is answered within 5. The place of a look is given
back only when its process is gone, so looks that cannot be killed do not pile up, and a second look
for the same account waits for the first, whatever its root, so one account holds one place at most.
The panel asks once at a time for a site and waits 2 seconds. An agent that is out of reach, late or
busy, or whose look failed, leaves an open problem as it is and is asked again later. When the agent
refuses, does not know the operation or answers `hidden`, the site is only named in the log, and it
is not looked at again before the next pass over the blocks, as at a start of the panel.

Every poll looks at the reported sites again, so the problem closes once the owner is right, the site
has another root, or it is suspended or deleted. The next poll also looks at a site whose older block an
edit has replaced. Until a start has come to a site, its open problem stands. So it does when the look
fails or takes longer than two seconds, as on a file system that does not answer; the other sites go on.
A look runs in a thread of its own, since a call into such a file system cannot be interrupted: a site
gets no second look while the first one lasts, and no more than sixteen go on at once.

A template of the operator may be stricter: `disable_symlinks on;`, also with `from=<home>`, counts as
the check. nginx follows no link then, so the owners are not compared for such a site.

The server block of a site that serves files answers 404 for a name that ends in `.php`, also with
digits after it, `.phtml`, `.pht`, `.phps` or `.phar`, in letters of any case. A file with another
ending, `.inc` and `.php.bak` among them, is served as it is. In a site with a PHP version the handler
of `.php` stands before this rule. nginx takes the first regular expression that matches, and the
overrides of the site stand before both, so a `location ~ \.phar$` of an administrator wins; a
`location` by prefix needs `^~` for that. A site that forwards has no such rule: its application gets
these requests.

At every start `hosting-web` renders the files of the sites that are there once more in the
background, so a site made by an older version gets the template of the new one without an edit. A
file that is already current costs neither a check nor a reload, except that nginx is reloaded once
for all the sites that forward, for the reason given below. The state of an active site does not
change, whatever the outcome, and its files are not touched. A `pending` site, one whose write was
cut short, gets its document root prepared and then its files, and becomes `active` or `error`; a
site in `error` gets its files, its root only when the root was the error, and becomes `active` when
they are accepted. A suspended site is rendered as suspended and keeps answering 403.

The block of an active site that serves https while the panel holds no certificate of the site, as after
a change by hand or by another ACME client, is left as it is until the certificate it uses is uploaded.
The log names the site, and so does the problem below when the block lacks a guard. A pair with the
names of the panel, `keel-panel-*`, counts only while both files are in `certs`: a block that names
files which are gone would be refused by nginx, so it is written without TLS. Only this pass leaves a
block on https: an edit of the site, its suspension, its resumption and the request of a certificate
write it without TLS, and a start writes the block of a suspended site and of one that forwards in any
case. A site whose TLS stands in a `panel/nginx-site.conf.j2` of the operator stays in this state too,
until the certificate is uploaded to the panel.

A block that was refused stays as it was and is tried again after 30 seconds and then at growing
intervals, up to an hour. Where the block in force does not check the document root, or serves files
without the 404 for the sources of PHP, the log says so at the level of an error with the domain, and
the problem `hosting.site.outdated`, critical and for the admins alone, names the site and the
reason. It closes with the next poll after a block of the site was accepted, by a retry or by an
edit, or after the site was deleted. A site whose block is not on the host has no such problem, even
when its user is missing too. While the agent does not answer at all, nothing is known of the blocks:
the log says that, and the open problems stand. A `panel/nginx-site.conf.j2` an operator placed under
`/etc/keel/templates` wins over the new text and has to be brought up to date by hand.

At every start `hosting-mail` and `hosting-ftp` compare their files with the rows in the background as
well, so mailboxes and FTP logins that came back with a restore work without being saved again. What is
the same costs neither a check nor a reload, and the row of what is served does not change; a row left
`pending` or in `error` becomes `active` once its files are accepted, unless it was changed meanwhile.
A suspended FTP login is in no list, and a start leaves its state as it is.
Without a row the files are compared only when the host has them, so a login or a domain that was
deleted does not work after a start either; a host without them gets none. Nothing is done and nothing
is said while the component is turned off or its packages, `postfix` and `dovecot-core` or `vsftpd`,
are not installed; nothing is installed for the sake of the rows. That, an agent that does not answer
and a write that is refused are looked at again after 2 seconds and then at growing intervals, up to an
hour. The four maps of postfix and the passwd-file of dovecot are written for all mailboxes at once,
whether the account has a hosting user on the host or not, since a mailbox belongs to `vmail`; dovecot
makes the maildir with the first letter. `postmap` runs when a map was written, and at a start also when one
of the three `.db` files is missing or a row is not `active` yet; one reload of postfix follows it. The
fourth map, `keel-panel-senders`, is the text file itself: postfix reads it only when it is reloaded, and
until then a mailbox that was suspended or an alias that was removed may still send. The passwd-file is
written after the maps, and also when a step of postfix failed, so a suspended mailbox takes no login over
IMAP then either; the row still carries the error of postfix. Before the first
changed map the panel writes the empty file `keel-panel-maps.pending` beside the maps and removes it after
that reload, so a start that finds it builds the maps and reloads postfix again; neither postfix nor the
installer reads it.

A login of vsftpd without its own file would sign in with the settings all logins share, so
`hosting-ftp` writes the files of the logins first and the list of passwords after them, at a start and
at every save, and lists a login only when its file is there. A save looks which files there are and
writes the missing ones too. A login whose file cannot be written, because its hosting user is not on
the host or not compared yet ([09-operations.md](09-operations.md)) or its directory is refused, is
left out of the list with a line in the log and tried again at the intervals above, and within seconds
after "Retry" of a hosting user is pressed; the others work. Its row is in `error` with the reason while
the host has no file of it. An `active` login that this save did not change stays as it is when its file
and its line with the same hash are already on the host; a login that was changed leaves the list until
its file is written. The file of a deleted login is removed only after the list without it is accepted;
one whose name the policy refuses stays, with one line in the log.

A site that forwards to an application ([05-modules.md](05-modules.md)) gets a `location /` with
`proxy_pass` to `http://<address>:<port>`. The address is an IP address and never a name:
`127.0.0.1`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10` or `fc00::/7`. The
port is one from 1024 to 65535 except 1500, 1501, 1502, 2375, 2376, 3306 and 5432, where the panel,
a container engine and the databases listen. Two sides hold the rule. `hosting-web` checks it when
the address is written and again at every render, and sends the template `target: { address, port }`
rather than a text. The template, which the agent has in its own binary, checks the address and the
port once more before its first line and fails the render with `host.error.render_failed` on any
other, so a panel that was taken over does not reach another address through this variable. It is no
wall against such a panel: the lines of `custom` and `host.fs.write` into `vhosts` are not checked
by the agent (see
[Threat model and review notes](#threat-model-and-review-notes)). The panel's own
port is known to neither side when an operator has chosen another than 1500; the panel speaks TLS
alone there, so a forwarded request gets no answer from it.

The application learns the client from `X-Real-IP` and `X-Forwarded-For`, which are replaced by the
address of the connection and never appended to, from `X-Forwarded-Proto`, `X-Forwarded-Host` and
`X-Forwarded-Port`. Headers in which the client could write a false address, name or path are
removed: `Forwarded`, `X-Forwarded-Prefix`, `X-Forwarded-Server`, `X-Forwarded-Ssl`,
`X-Forwarded-Scheme`, `X-Forwarded-Protocol`, `X-Url-Scheme`, `Front-End-Https`, `X-Client-IP`,
`True-Client-IP`, `CF-Connecting-IP`, `X-Cluster-Client-IP`, `Fastly-Client-IP`, `X-Original-URL`,
`X-Rewrite-URL` and `Proxy`. `Upgrade` is passed on only for `websocket`, decided by two variables
of the server block: any other protocol, `h2c` above all, would open a tunnel in which nginx no
longer replaces these headers. The answer may take 300 seconds. The body of a request may be 100 MB,
unless the own lines of the site set `client_max_body_size` outside a `location`. The block has no
`root`: the only files it serves are the answers to the challenges, whose location names their
directory itself. The challenge location and the `403` of a suspended site work as for any other
site, and a suspended one names no address at all. One that is being deleted answers `503` and names
no address either.

An agent that is killed between writing a block and reloading nginx leaves a current file that nginx
has not read, and the next render of the same block changes nothing and reloads nothing. For a site
that forwards, `hosting-web` therefore asks for a reload whenever the file was already current, and
the site counts as moved or emptied only after it.

The template takes `target` and `removing` as variables that may be absent, so an agent of this
release renders the sites of a panel of the previous one while the two are updated in turn. The way
back is not covered: after a rollback to the previous release forwarding does not work, since that
release knows nothing of the address, and the site serves its folder. The address stays in the row,
so the start of a release that knows it opens the site to its application again; a site deleted in
between has to be published anew. A template an operator placed under `/etc/keel/templates` before
serves the folder of such a site until it is brought up to date.

## Configuration templates

A product owns only its own files in the include directories of the services it manages — the
files with its `drop_in_prefix` — and never edits a file that belongs to someone else. This is
what lets two products, or a product and a hand-configured service, share one nginx or one bind
on a host; on one host they do so through the same agent.

Templates are contributed by product modules, not by the library:

```rust
r.contribute(ConfigTemplate::new("bind/zone.j2", include_str!("../templates/zone.j2")).validate("named-checkzone"));
```

The operator may override a template by placing a file of the same name under
`/etc/keel/templates/` (the directory `keel privileged --templates` names), which the agent reads
before the compiled text; template ids are unique across the loaded set, which the freeze checks,
so two products' overrides never collide. The render is minijinja with undefined variables
strict, and the `validate` of a request wins over the template's named check. The kernel side sends the template id and its variables;
the agent renders the template (the template engine lives outside the kernel), writes the result
to a temporary file beside the target, swaps it into place keeping the previous content, mode and
owner, runs the named validation check, reloads the service, and rolls the file back — restores
what was there, or removes a file that did not exist — when the check or the reload fails,
reloading again after a failed reload. The check runs after the swap because a check such as
`nginx -t` validates the whole configuration in place and cannot be pointed at one drop-in, which
the M2 spike showed; a broken file is in place only for the duration of the check and the service
is reloaded only after the check passes, so a running service never reads it. All of it runs under
the lock of the host, so a swap, its check and its rollback are never interleaved with another
operation that takes that lock. The copies that run outside it write only into the roots of the
dumps and the archives, into homes and into maildirs, where no drop-in of a service lies. An
apply whose rendered file equals what is there changes nothing and answers `changed: false`. The
response reports whether the file changed (`changed`).

A service somebody turned off takes no reload. When `systemctl reload` fails, the agent asks for
`ActiveState` and `UnitFileState` of the unit. `inactive` and `disabled` or masked means that it is off
on purpose: the checked file stays, nothing is reloaded and the response says so with `reload: false`,
so accounts are suspended and sites removed while the web server is off and the service starts with
what was written. A unit that is `failed`, that should run and does not, or whose state cannot be read
is the failure it always was, with the rollback. No operation that writes a file starts or restarts a
service. `Services::refresh` of `keel-host` answers whether the service was reloaded, and
`Services::reload`, which a person calls on the Services screen, makes a reload that was left out an
error.

The acceptance tests for this path are in [../plan.md](../plan.md): at M2 an invalid template
rolled back on nginx, proven by the host spike on the demo machine, which `keel-host-agent`
replaced and the close of M4 removed; at M4 a broken template rolls back without downtime, proven
in CI against a stub check and reload and on a machine by `hack/host-vm.sh` and `hack/dns-vm.sh`,
where `named` keeps its process and its serial and answers every query during the broken apply.

## The agent protocol

One request and one response per operation; the same frames go over the unix socket on a single
host and through a tunnel of the link to a remote node ([13-cluster.md](13-cluster.md#tunnels)).

```
→ {"id":1,"op":"host.template.apply","actor":{"login":"alice","level":"user"},"request_id":"req-1a2b","product":"dns",
   "args":{"template":"bind/zone.j2","vars":{…},"dest":{"root":"zones","name":"keel-dns-a.org.zone"},"mode":"0640","owner":"bind",
           "validate":"named-checkzone","reload":"named"}}
← {"id":1,"ok":true,"data":{"changed":true}}
→ {"id":2,"op":"host.service.reload","args":{"name":"nginx","validate":"nginx.test"}}
← {"id":2,"ok":false,"error":{"key":"host.error.validate_failed","detail":"nginx: [emerg] …"}}
```

A request carries `id`, `op`, the `actor` (login and level of the principal on whose behalf the
kernel is calling), the `request_id` of the kernel call, the `product` that owns the calling
module (the bundle that names it, [05-modules.md](05-modules.md)), and `args` shaped by the
operation's schema. A request to a node of a cluster also names it in `node`
([13-cluster.md](13-cluster.md#the-number-in-a-call)). A response carries the same `id` and either
`ok: true` with `data` or `ok: false` with an `error` whose `key` is an i18n key and whose `detail`
is the raw output of the failed step. The key surfaces unchanged in the call envelope, so a validation failure on the host
reaches the form as a keyed error ([10-contracts.md](10-contracts.md)). A request is one line of
at most 1 MiB; a frame with a field it does not know, a duplicate field or a nesting deeper than
the parser's limit is refused with `host.error.frame`, and an argument of the catalogue with a
field the operation does not know with `host.error.args`; `host.node.facts` and `host.panel.seen`
alone ignore such a field. The answers of the catalogue are `created`, `removed`, `changed`,
`entries` and `services`, as each operation fits.

Two kinds of answers carry a descriptor: the answer to `host.plugin.spawn` hands the kernel's end
of the plugin's socket pair, and the answer of an operation made with `AgentOp::stream` hands the
stream it opened. Either goes out with `sendmsg` as the ordinary line and one `SCM_RIGHTS` control
message holding exactly one descriptor; the client reads it with `recvmsg` and marks it
close-on-exec. The agent closes its copy when the client sends its next line or hangs up. An answer
that is an error carries no descriptor. The line beside a descriptor fits in 64 KiB, or the client
refuses the answer, so an operation that opens a stream returns no large data. A stream the operation
relays itself, such as a serial port, ends with the agent, while one handed as a ready descriptor
does not.

Progress and cancellation of long agent operations are not fixed by this revision; on the kernel
side a long host operation is a task. What reports its progress is a job, of a product ("Jobs") or of
the software (see "The software catalogue"), which the caller polls.

## Cluster

One installation can manage several servers, each with its own agent. How a node joins, how its
connection is kept and what an operation sent to it can answer is in
[13-cluster.md](13-cluster.md). What this document says about the agent holds on a node too.

### Choosing the node

The node is chosen by data, per operation, and never by an attribute of the function. One function
starts every virtual machine of an installation, whichever node holds it, a list spans the nodes,
and one task of a move works with two of them, so nothing about a function says where its
operations go. The row says it:

```rust
let machine = load(&call, id).await?;
call.on_node(machine.node_id);
let origin = Origin::new("vm", call.principal(), call.request_id());
call.after_commit(move |_| async move {
    host.node(machine.node_id).on(origin)
        .op::<StartArgs, Started>("vm.machine.start", &args).await
});
```

The rules:

- Every function runs in the kernel: the transaction, the permissions, the limits and the audit stay
  in one place, and only a host operation travels. `r.invoker` stays reserved and M8 does not fill it.
- `host.node(id)` is a view of the same executor that puts the node into `Origin`; an operation
  without it goes to the host the kernel runs on, over `agent.sock`, so code written for one host
  stays as it is. An operation has one node; a function may address several, one operation each.
- The id is one the function read from its own rows. A node named by a caller, as when an
  administrator picks where to create something, is first looked up in the registry within the
  caller's rights; a parameter never reaches `host.node` directly.
- The frame that leaves the panel carries the node id. An agent knows its own from `node.yaml` and
  refuses a frame addressed to another with `host.error.policy`, so a mistake in routing cannot act
  on the wrong machine ([13-cluster.md](13-cluster.md#the-number-in-a-call)).
- The node is in both trails. The agent writes it into every journal record. The audit event of the
  kernel is raised after the commit or the rollback and does not wait for `after_commit`, where the
  host operations run, so the function names the nodes it is about to address with
  `call.on_node(id)`; `audit.list` shows them and filters on them.
- A node that is unreachable fails the operation and not the function: `host.error.unreachable`,
  code `unavailable`, with the parameter `node`. A call that only changes rows succeeds, and what the
  node must do is left to a task, which can wait for the node and try again.
- An operation that got no answer has an unknown outcome, and its error says so. A change that must
  not happen twice carries an id chosen by the caller, under which the node remembers what it did; the
  id is written down before the operation is sent.
- Work longer than the answer limit of an operation runs on the node as a job ("Jobs" above), which
  outlives the agent, the connection and the kernel; the task on the kernel side polls it.
- A page never asks a node. What screens show of the nodes comes from rows a background loop keeps,
  with the time they were read.

## Threat model and review notes

The agent under root is the main attack surface of a host-managing product: the path policy,
symlink and time-of-check races, the exec allowlist, and product `AgentOp` handlers. The measures
are fuzzing of operation schemas, a security review at M4 and again at M7, and the journald
record of every operation.

What a compromised panel gains from `host.software.*` is a choice among the modules the catalogue
lists and the policy allows: it can install and remove those modules of PHP, each time restarting
PHP-FPM, and so slow down or break sites that need them, and it can install the server for clients
and MariaDB, and remove each while it is empty. Through the other operations it can drop the
databases and logins of its own product first, so emptiness guards what an administrator made by hand,
and the data directory stays in any case. It cannot name a package, a version, a source
or an option, reach a program the catalogue does not install, remove a package that depends on a
module, start a service an administrator stopped, or write what the worker reads, since the jobs are
the agent's and the worker checks them against the catalogue and the policy again. What it can fill
is bounded: one job at a time, 20 kept, a log of at most 4 MiB each. The packages themselves are
trusted as far as apt trusts the sources of the host, and their scripts run as root.

`bind`, `vsftpd`, `mail` and `web` let an administrator of the panel, and so a compromised panel, open
a name server, an FTP server, a mail server and a web server with PHP on a host whose policy
does not forbid them, without root. The packages are fixed in the agent, the commands take nothing from the request, and a
configuration that is not Keel's is left as it is. Root who wants none of them writes `deny: [bind,
vsftpd, postfix, nginx]` into `software`.

The program `containers` gives away more than the others. An administrator of the panel, and so a
compromised panel, can install Podman on any server whose policy does not forbid it, without root. It
can then pull any image and run the code in it, take memory up to the limit of the slice of the
containers, fill the disk with images and open the ports of its containers. This changes most a server
that only answers for DNS, where nothing of the panel ran foreign code before. What it does not get is
root. Podman gives the containers of the panel user numbers of their own always. The recipe writes
`shared_ids: refuse` and nothing wider, and neither the request nor the answer of the check puts a word
into its command line. No second way to the engine appears: the panel still reaches it only through the
operations and rules of [15-containers.md](15-containers.md). A hole in the kernel or in the engine
stays a risk, as it was for containers root had allowed by hand. Root alone keeps `shared_ids: accept`,
`allow`, `folders`, `trusted_networks`, `labels`, `registries` and the change of the engine. Root who
wants none of it writes `deny: [containers]` into `software`, or takes `containers` out of `allow` in a
file that has `deny`, and restarts `keel-privileged.service`: the installation is then refused before
anything is changed. `deny` does not take away containers that are already set up; that is the section
`containers` of the policy.

More is given away on a server where an engine is there already: any Docker, or a Podman with containers
and a closed storage. There the check refuses nothing, and one job writes the section, which opens the
containers root made by hand to the panel; until then the panel did not see them. By the table in
section 5 of [15-containers.md](15-containers.md#5-operation-by-kind) a compromised panel can then read
the logs of every one of them and the values of the environment of all but the violators, and these are
often secrets of root: passwords of databases, tokens. It can stop every one of them; start and restart
all but tainted violators, and open a terminal in a foreign one that has user numbers of its own, both
after the checks of section 7; remove every stopped one but a violator; take a foreign one of Podman
under management; and restart the engine with everything in it, unless section 6 forbids it.
`shared_ids: refuse` closes none of this but the terminal: it forbids to create containers. The same
goes for the containers a removed Podman left in its storage, which come back with the package. Root who
keeps containers of his own on such a server and does not want them in the panel forbids the program
before the panel is given to anybody.

Three things about MariaDB are left open and known. Its package starts the server inside apt, and the
agent can ask it only when apt is done. Settings an administrator left in `/etc/mysql` that are
stronger than those of the agent can therefore open port 3306 for that time, and a worker killed in it
leaves the server running, `partial` in the list, until the installation is repeated. An
installation takes over a data directory that belongs to `mysql` with every account in it: the agent
refuses nameless ones and a `root` of another host, while any other login works again with the
password it had. And a mark an interrupted installation left counts for a MariaDB an administrator
installs by hand afterwards as well: until the installation is repeated the panel does not start that
server, the repeat stops it when it answers the network, and a removal takes it unasked while it is
down, though its data stays.

The review of M4 went over the agent, the root half of the update and the release verifier as an
adversary would, and every finding it fixed carries a named test in the crate it concerns: the
re-exec's environment and group, the id that means "unchanged", a service named like an option,
world-writable placements, unbounded reads, the frame fields in the journal, the request file
read twice by path, a request moving to an older version, the unpacker counting the ustar size
where tar reads the PAX size, and group or other write bits in an archive. The frame parser and
the manifest verifier are fuzzed by bounded property tests (`proptest`) in the ordinary test run,
since the runner has no nightly toolchain for a coverage-guided fuzzer. Four findings it recorded
as left open are closed since, each with a named test: a process an operation runs had no timeout, so
a hung check held the lock for every later operation (`timeouts`,
`a_process_past_its_timeout_is_killed_and_the_lock_released`); `host.pkg.*` had no allowlist
(`packages`, `a_package_outside_the_allowlist_is_refused_and_journalled`); the unpacker had no
bound on the number of entries, a finding that needs the signing key (at most 1024, counted before
anything is extracted, `an_archive_with_too_many_entries_is_refused_by_the_unpacker`); and the
arguments of a product operation are the product's types, which the SDK did not hold to
`deny_unknown_fields` (`AgentOp` decodes them so that an unknown field is an error, in a struct
reached through structs, options, sequences, tuples and externally tagged enums, and not inside a
map value, a flattened field or an enum tagged internally or left untagged,
`an_operation_with_an_unknown_argument_is_refused`). Left without a fix, and recorded in the M4
exit checklist of [../plan.md](../plan.md): the owner of a placement may be any account of the
host, since `bind` has to own zone files.

The review of M5 went over the modules of `panel`, the license and the reset links. It fixed, each
with a named test: overrides that could make nginx open or write any file, claim other names or
close the server block, and a pool override opening a section of its own; a site, an alias or a mail
domain claiming a name inside a zone of another account (`DnsProvider::foreign`); a mail domain
below administrator level for a name outside the zones of its own account and of its non-root
ancestors (`hosting.mail.domain.error.unproven`); a zone created below administrator level inside a
zone of another account, unless a non-root ancestor owns it (`dns.zone.error.inside_foreign_zone`);
a client charset from the host's option files undoing the escaping of MariaDB literals, and a name
reaching a comment line of a dump; reset links outliving a password set another way, a replaced
address or a principal raised to owner; and an older signed lease replacing a newer one. The lease
verifier, the template inputs and the MariaDB statement builder are covered by bounded property
tests. Left without a fix, and recorded in the M5 exit checklist: an FTP directory is confined by
name, and the hosting user can turn it into a link that vsftpd follows at login, with no more than
that user's rights; a zone for a name registered by someone else can still be created by any
customer, since zone creation proves nothing about ownership, so the mail-domain rule stops the
capture of names already on the installation by another customer but does not prove ownership of the
registered domain, and a proof of control by a DNS lookup waits for a resolver; the agent renders a
template with the variables the kernel sends, so a compromised kernel reaches the override lines
unchecked, a variable schema in the agent belonging to the M7 review (the address of a forwarding
site is the one variable a template checks itself); and an offline lease cannot tell a clock set back
before the first start.

Self-update under root has its own risk: a compromise of the release signing key is a compromise
of every installation. The measures are the offline key, `previous_keys` in the binary, and a
root unit that knows one operation and does not read commands from the request.

The alternative considered for this boundary was an in-process root executor, as in the first
revision of the design. The review kept the split and added three refinements that are now part
of it: one privileged code path (`privileged`) with the `update` and `host` policies instead of two
root programs; resources addressed by identifiers, never by paths; and impersonation by re-exec
rather than by changing credentials in place. The full record is in
[11-decisions.md](11-decisions.md).

## Milestones

| Milestone | Scope for this layer |
|-----------|----------------------|
| M2 | a thin agent spike in a separate bin crate, `keel-spike`, removed at the close of M4: socket with `SO_PEERCRED`, `host.user.create`, `host.template.apply` with validate and rollback on nginx under a policy in the shape of `agent.yaml`, every operation written to the journal with actor and request id; done when, on a VM, the spike creates an operating-system user and a vhost through the agent from an unprivileged uid and an invalid template rolls back — shown by the spike's own script on `keel-demo`; the spike depended on no workspace crate and was replaced by `keel-host-agent` in M4 |
| M4 | `keel-host` in full — users, files, services, template, pkg, `AgentOp`, the `host` module; `privileged` with the `update` policy (check, apply, rollback, pre-update dump, anti-rollback); `dns` on bind; done when no process except `privileged` runs as root, a broken template rolls back without downtime, and an operation outside `file_roots` is refused and audited |
| M5 | `host.user.modify`, `host.service.start`, `stop` and `status`, `host.exec` with a `dest`, `host.home.*` with the worker `keel agent-home`, `mariadb.exec`, `account_roots`, the `panel` section of the policy and its roots; done when `install.sh --product panel` installs the daemons of `panel` on a clean host and a site with a Let's Encrypt certificate set up by the wizard is served |
| M7 | `host.plugin.account`, `spawn` and `stop`, the `plugins` section of the policy and the tool `kill`; a plugin runs as `kp_<id>` started by the agent, which hands its stdio back over the agent socket with `SCM_RIGHTS` rather than through a unit per plugin started by `systemctl`: the plugin speaks over its stdio to `serve`, which a unit gives only through socket activation and unit files the agent would have to write and remove; an `exec` plugin needs a process per frame, which a unit start per frame makes slow; the same path runs on macOS and in the tests through the in-process agent without systemd; and the end of the process shows as the end of its output. The kernel reaches the agent through `PluginLauncher` in `keel_sdk::system`, provided by `keel-host`, and never becomes root |
| M8 | `Remote` executor, node PKI and enrolment, `keel-system::cluster`, `host.node(id)` with the node in `Origin`, the frame, the journal and the audit |

The order and the full done-when conditions are in [../plan.md](../plan.md).
