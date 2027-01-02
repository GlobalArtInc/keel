# KeelContainers: Docker and Podman

Status: the specification of the first release, none of which is in the repository yet; it builds on
the existing kernel, host agent ([06-host.md](06-host.md)) and KeelPanel, and on the byte stream,
the reads outside the shared lock, the node link and `AgentHold` of KeelVM, which are not here yet
either.

KeelContainers, product id `containers`, manages Docker and Podman on the panel server and on remote
servers: containers, images, volumes, networks, registries and Compose stacks, and it publishes a
container on a domain through KeelPanel. KeelKube, which connects to Kubernetes clusters, is a
separate product ([16-kubernetes.md](16-kubernetes.md)).

## 1. Scope of the first release

- **Only the agent talks to the engine.** The panel asks to create a container with these settings;
  the agent checks the request against its own rules and writes the engine request itself. Direct
  access to an engine equals root on the server.
- **Only `admin`.** Containers of resellers and users come with the second release.
- **Debian 13**, on the panel server and on remote servers. On another system the section says that
  the system is not supported.
- **One engine per server**, Docker or Podman. A server with no engine gets Podman from Debian,
  because only Podman separates containers from the server without further configuration.
- A remote server runs the Keel agent and is joined through the node link of KeelVM.

## 2. What is promised

The adversary is a **compromised `keel` process**. It calls any agent operation with any arguments,
reads the database and, when KeelPanel is enabled, can run its own PHP under the uid of a customer
(100000–165535). Confirmations on a screen do not hold it: everything in this document that limits
it is checked by the agent.

**The promise.** Through the `containers.*` operations such a process does not get root on the
server, if four conditions hold:

1. The user numbers in the container do not coincide with the user numbers of the server
   (section 3).
2. There is no hole in the kernel, in the engine or in runc/crun.
3. Root has not loosened the rules in `agent.yaml` itself (`shared_ids`, `allow`, `folders`,
   `trusted_networks`, `labels`).
4. The server has no other way into the engine: port 2375, a socket proxy open on an address of the
   server, or the `keel` process in the group `docker`. Such a way in is dangerous without Keel too.
   The agent looks for it and shows it as a problem; it cannot close it itself.

**Not promised.** A compromised panel reads and damages the data of its own containers, sees their
secrets, stops any container, opens ports of its own containers, downloads any image and spends CPU.

| What is taken over | The attacker gets | The attacker does not get |
|--------------------|-------------------|---------------------------|
| a container of the administrator | its own data, its network, the services it can reach | the server, while the conditions above hold |
| a container of a customer (second release) | the data of that account | other customers and sites |
| the panel | data and secrets of its own containers on every server, the logs of all containers, stopping any of them, ports to the outside, registry passwords, Kubernetes clusters with the rights of their keys | root, while the conditions hold. On a server with `shared_ids: accept` it is taken to get root |
| the agent or root of a server | that server entirely and everything that was sent to it | other servers, the database of the panel |

## 3. User numbers

### Why dropping capabilities alone is not enough

1. Docker running as root creates device files from image layers itself while it unpacks the image
   (`pkg/archive/archive_unix.go`, 26.1.5: `Mknod` for `TypeBlock`, skipped only inside a user
   namespace). `containers/storage` does the same. The container needs no `MKNOD` for this.
2. Inside the container such a device cannot be opened: the device list of its cgroup prevents it.
3. A process of the container can, however, change to any uid. With the uid of `keel` or of a
   KeelPanel customer its root directory is visible from outside through `/proc/<pid>/root`: the
   `PTRACE_MODE_READ` check asks for matching numbers, not for root. This path goes around mode 0700
   on directories of the server.
4. The kernel does not forbid opening a device file through this path (`may_open_dev` looks only at
   `nodev` of the mount itself). What follows is writing to the disk directly. Setuid files do not
   work the same way: the kernel treats a foreign mount as `nosuid`.

Only numbers that do not coincide close this. `CAP_SETUID` cannot be dropped: without it most images
do not start.

### Modes

| Engine | Mode | The promise |
|--------|------|-------------|
| Podman | **a range of its own for every container, always**. The panel cannot turn it off | holds |
| Docker with `userns-remap` | one range for the whole engine: containers are separated from each other more weakly, but are separated from the server | holds |
| Docker without `userns-remap` | numbers are shared with the server | **does not hold.** By default `shared_ids: refuse`, see section 5 |

Without separated numbers Keel shows containers and their logs and starts and stops them. Root turns
on creating, the terminal and updating with the line `shared_ids: accept`, and on that server the
panel counts as equal to root.

### What the agent does

- The agent assigns the ranges itself instead of `--userns=auto`: 65536 numbers out of `id_range`.
  The range is recorded in the state and does not change when the container is recreated. `auto`
  needs a `containers` entry in `/etc/subuid`, picks the size by the image and may give another
  range on recreation.
- Creation goes through the native Podman API (`/libpod/containers/create`, `userns: private` with
  `idmappings`), not through the Docker-compatible one.
- `id_range` must not overlap the accounts, `/etc/subuid`, `/etc/subgid` or the `uid_range` of the
  policy. It is checked when the agent starts and before every creation. The default,
  700000000–968435455, is 4096 containers.
- Volumes and folders are mounted with `idmap`: the disk holds the numbers as the container sees
  them (0–65535), so recreation and a volume shared by two containers work. To be proven on the
  stand (C4).
- The agent does not turn `userns-remap` on: it hides all earlier containers and images. The screen
  shows how to do it on an empty Docker. The `dockremap` range is checked for overlaps the same way.

**What separated numbers break.** Images with numbers above 65535; volumes on NFS and on file
systems without `idmap`; containers that need real rights on the server (mounting, some VPNs,
managing the network of the server), which are forbidden anyway. A network shared with another
container (`network_mode: service:`) is not supported in the first release. Where layers get no
`idmap`, Podman copies the image for every range, which costs space and time; to be proven on the
stand (C4).

**The second layer, needed in any case:** `PrivateDevices=yes` and `DevicePolicy=closed` in
`keel.service` and `keel-link.service`. The `keel` process does not open a disk device, wherever the
file came from. This does not cover PHP processes, so condition 1 remains the main one.

## 4. Three kinds of container

The agent computes the kind from the `inspect` answer of the engine and from its own records. The
panel only displays it.

- **Own:** there is a record in the state, the full container id matches and `inspect` equals the
  record.
- **Foreign:** there is no record, but the agent could itself have created everything that `inspect`
  shows. These differences are allowed: labels, the log settings, the restart policy, the usual
  capability set of the engine, shared numbers, and `/etc/localtime` and `/etc/timezone` mounted
  read-only.
- **Violator:** everything else. Privileged; capabilities beyond the usual ones; devices; the
  network, pid, ipc, uts or cgroup namespace of the server; `--userns=host` where the engine
  separates numbers; seccomp, AppArmor or the `/proc` masks taken off; a folder of the server
  outside `stacks` and `folders`; a volume that is not `local` or has non-empty `Options`; entering
  the namespace of another container; another runtime; runtime hooks and annotations; **a setting
  the agent does not know**.

The check reads the whole answer of the engine. Every field must be in the list "known and safe" or
in the list "known and forbidden". A field outside both lists with a non-empty value makes the
container a violator; empty means `null`, `false`, `0`, `""`, `[]` or `{}`. The list is tied to the
API version and is tested against `inspect` snapshots of each engine.

An own container that somebody changed by hand becomes foreign or a violator, its record is marked
`drifted` and the problem is visible. A verdict carries reasons as keys (`containers.violation.*`)
with parameters, such as a volume name, a path or a capability, and the screen words them.

Podman does not copy the annotations of an image to the container, so an annotation outside the
short list of harmless ones was given by a person, and the image cannot make its container a
violator.

An ordinary Compose stack with `./data:/data` is therefore a violator until root has named the
folder in `folders`.

## 5. Operation by kind

"Shared" means that the user numbers of the container coincide with those of the server and there is
no line `shared_ids: accept`. This is any container of Docker without `userns-remap` and any foreign
Podman container made without separate numbers, which is how Podman makes them by default. The
stricter of the kind column and the last column applies.

| Operation | Own | Foreign | Violator | When shared |
|-----------|-----|---------|----------|-------------|
| `list`, `get`, `samples` | yes | yes | yes | yes |
| `logs` | yes | yes | yes | yes |
| `env.read` (values) | yes | yes | no | yes |
| `file.read` (the content of a settings file, never of a secret one) | yes | no | no | yes |
| `stop` | yes | yes | yes | yes |
| `start`, `restart` | yes, after section 7 | yes, after section 7 | only if not tainted, section 6 | own: no; for the others the kind column decides |
| `terminal` | yes | yes, after section 7 | **no** | **no**: from a terminal one can change the uid and walk the chain of section 3 |
| `create` | yes | — | — | **no** |
| `adopt` (take under management) | — | yes | no | Podman: yes, the new container gets a range of its own. Docker: no |
| `update.start` | yes | no, `adopt` first | no | no |
| `recreate` (the Edit button: a new description, the same path as `update.start`) | yes | no, `adopt` first | no | no |
| `change` (new ports, new settings files or both, the same path as `update.start`) | yes, outside a stack | no, `adopt` first | no | no |
| `update.revert` | yes, only to the recorded previous one | no | no | no |
| `update.state`, `op.state` | yes | — | — | yes |
| `remove` | yes | only a stopped one | no | yes |
| `file.put`, `file.remove` | yes | no | no | no |
| `folder.create` | own stack | no | no | no |
| `terminal.resize` | only a session of this same connection to the panel | the same | — | — |

| Operation on the rest | Rule |
|-----------------------|------|
| `engine.info`, `usage`, `image.list`, `volume.list`, `network.list` | reading, always |
| `image.pull` | section 10. A new image starts nothing and changes no foreign container |
| `image.remove` | only an image that no container needs and that is not recorded as a previous one |
| `volume.create`, `network.create` | only the `local` / `bridge` driver, without `Options` |
| `volume.remove`, `network.remove` | only ones that Keel created or took over and that nobody uses. Foreign ones are removed on the server |
| `engine.restart` | only when no violator is closed by the reverse rule of section 6: a restart of the engine would bring it up past the ban. The screen warns that all containers stop. The panel offers it also when the agent answers that the engine is stopped |
| `ports.apply` | **there is no such operation**, section 9 |

The own containers are run by Keel. Whoever stops one on the server with `docker stop` or `podman
stop` finds it up again within a minute, as far as its `restart` field allows: the record still says
`want: running`, and the service takes the stop for a failure. A container stays down only after the
`stop` of Keel. Foreign containers are not touched.

These operations are absent on purpose: copying files into and out of a container, `exec` of an
arbitrary command, `commit`, `build`, `load`, `rename`, and editing the settings of the engine.

## 6. Taint

A violator works with rights close to root: a container with the engine socket, a CI runner. Whoever
writes into its volume or reaches its network controls it.

For every violator, running or stopped, these are **tainted**:

- all its named volumes, the read-only ones too: its keys can be read from them;
- every folder of it inside `stacks` and `folders`, together with everything above it up to the root
  of the list and everything below it;
- all engine networks it is in. A network that root names in `trusted_networks` does not taint: this
  is how a network shared with a reverse proxy is allowed.

A folder of a violator above the roots of the lists (`/`, `/srv`) taints nothing: otherwise a
metrics collector with `/:/host:ro` would close every folder. The same holds for volumes: a folder
inside the storage of the engine, or the storage itself, taints every volume it covers, and a folder
above the storage (`/`, `/var`) taints none. This is a deliberate assumption, stated with the example
of `agent.yaml` (section 15).

The ports a violator publishes, and what it listens on in the network of the server, are reachable
from any container through the gateway, like any service on the internet. That is not taint.

1. A Keel container is not created and not started with a tainted volume, folder or network. The
   same holds for a terminal in a foreign container that uses one.
2. **The other way round.** The agent keeps the list `touched`: the volumes and folders that a Keel
   container, or a foreign container in which Keel opened a terminal, could write to at least once.
   An entry is not dropped when the container is removed, only together with the volume. A violator
   that uses anything in `touched`, or is in a network with a Keel container, is not started and not
   restarted through Keel: only `stop`.
3. When a person attached a violator to a Keel volume or network themselves, what is running is left
   alone. A problem is raised and the next start is refused with the reason.

A refusal names the neighbour and the resource: "the volume `ci_data` is used by `ci-runner`, which
has access to the engine socket".

## 7. Before every start

The same for `create`, `start`, `restart`, `update.start`, `recreate`, `change`, `update.revert`,
`adopt` and every start the service of section 11 makes. All of it happens under one server lock,
`engine`, the engine call included: otherwise another operation attaches a volume between the check
and the start. `stop`, reads, `logs` and long waits do not take the lock.

An own container goes through every step and a foreign one through steps 1, 3, 4, 6 and 8. A
violator goes through step 1 and the reverse rule of section 6 (rule 2) only: root chose its folders
and rights, the policy of Keel does not apply to them, and what matters is that the panel could not
have reached them.

1. `inspect` gives the kind of the container. The kind changed: refuse. Podman does not show hooks,
   device rules, sysctls, partly removed masks or a seccomp profile turned off through its API, so
   the agent also reads the `config.json` of the runtime (`OCIConfigPath`). A foreign Podman
   container without it, one that has never started, is a violator.
2. The number mode is the same as before, the range is the container's own, nothing overlaps.
3. Volumes are `local`, their `Options` are empty, they are not tainted.
4. Folders: the agent builds the path and opens it one component at a time with `O_NOFOLLOW`; a link
   anywhere means a refusal. Permissions as in section 8. Not tainted. Still allowed by the current
   `agent.yaml`.
5. Settings files are in place and the mark of each (section 8) equals the recorded one.
6. Networks are not tainted. A network is found by its exact name and passed to the engine by its
   full number: the engines take a name made of hexadecimal digits for the beginning of the number of
   another network.
7. Ports are free, are not service ports, and the rules of section 9 are in place.
8. The engine directories (`/var/lib/docker`, `/var/lib/containerd`, `/var/lib/containers/storage`)
   are closed to others. If not: a refusal and the command that fixes it.
9. After `create`, `inspect` again and compare with the description: labels and settings of the
   image may have added something. Not equal: the container is removed without having started.

When the policy has become narrower, what is running is left alone, a start is refused and the
problem is visible.

## 8. Capabilities, folders, files

**Capabilities.** The agent always sends `CapDrop: ALL` and adds ten: `CHOWN`, `DAC_OVERRIDE`,
`FOWNER`, `FSETID`, `KILL`, `NET_BIND_SERVICE`, `SETGID`, `SETPCAP`, `SETUID`, `SYS_CHROOT`. Against
the Docker set this drops `MKNOD`, `SETFCAP`, `NET_RAW` and `AUDIT_WRITE`; against the Podman set
only `SETFCAP`. The price: packages that set file capabilities do not install and `tcpdump` does not
work. Of the dropped ones `SETFCAP`, `NET_RAW` and `AUDIT_WRITE` can be returned with `allow`, for
example `allow: [cap:SETFCAP]`; `MKNOD` cannot. The seccomp and AppArmor profiles of the engine are
not turned off.

**The AppArmor profile of Podman.** Debian 13 runs `crun` under a profile of its own, `crun`, which
forbids nothing. `crun` therefore counts itself as confined, and a confined process may not leave its
profile under `no-new-privileges`, which every own container has. So `crun` stacks the profile of the
container on its own, and the processes of a container are labelled
`containers-default-0.62.2//&crun`. The profile that Podman 5.4.2 brings lets them signal and look at
the label `containers-default-0.62.2` alone. The stacked one is another label, and they can neither
signal each other nor read `/proc/<pid>/exe` of a neighbour: `gosu` waits forever for its own
threads, so images such as MariaDB never start, and an init does not pass the stop on.

The service loads the profile under the same name: the text of Podman with the two rules Podman has
added since.

```
signal (send,receive) peer=containers-default-0.62.2//&*,
ptrace (trace,read) peer=containers-default-0.62.2//&*,
```

Podman finds a profile with that name in the kernel and does not load its own. The rules open nothing
towards the server: they name only labels that begin with the profile of containers, which the
processes of the server do not carry. Between two containers of Podman they do change something.
Before them AppArmor refused a signal from one stacked container to another; now it does not, their
profile is one. What keeps containers apart is their own numbers of processes and of users. A foreign
container that shares the processes of the server (`--pid=host`) and may send any signal can reach the
processes of other containers, as the rules of Podman mean it to. Every container of Podman on the
server gets the two rules, a foreign one too. Nothing is written into `/etc`. The copy of Keel is
loaded over any other profile of that name, a later one of Debian or one an administrator wrote in
`/etc/apparmor.d`: what they add holds only until the next pass of the service. The profile of Docker
is not touched: `runc` does not stack.

A running container gets the two rules without a restart, but only once, and a process that already
hangs, such as a `gosu` that never finished its start, does not recover: restart its container. The
kernel, 6.12 of Debian 13 as measured, takes a process under a stacked label to the text that comes
first after its own and to no later one. So an update of Keel reaches the containers that run through
it. When somebody loads the text of Podman over the one of Keel, the service puts the rules back, and
they hold for new containers and for what `exec` starts; a process that ran through both changes stays
under the text of Podman until its container starts again. The same goes for a later change of the
text by Keel. A profile taken out of the kernel leaves the running containers without any until they
start again.

**Directories.** `<stacks>` and `<stacks>/<stack>` are `root:root 0700`, made by the agent. A data
folder `<stacks>/<stack>/<folder>` has the owner chosen on the screen (the number inside the
container, 0–65535) and mode 0750. Only a folder of the first level is mounted, never the directory
of the stack. Under Docker with `userns-remap` the agent adds the start of the range.

**`folders`** are ready directories that root has named, such as `app-data: /opt/app/data`. At least
one directory above each of them must belong to root and let no one else in (`0700`), else a refusal
with the command. Forbidden are `/` itself; `/etc`, `/boot`, `/dev`, `/proc`, `/sys`, `/run`,
`/var/run`, `/usr`, `/root`, `/home` and the directories of Keel and of the engines, together with
everything inside them (`/etc/x` too); and any folder that has a forbidden one inside it.

**Settings files and secrets** are written with `file.put {owner, name, content, secret, op}`.

- `owner` is the number of an own container or of a stack from the state of the agent. There is no
  other kind of owner.
- Files lie in `/var/lib/keel-containers/files/<owner>/<mark>`: the directories are
  `root:root 0700`, the file is 0444. The directory is outside `stacks`; from outside one cannot get
  through, inside the container any user of the image reads the file.
- The mark is HMAC-SHA256 of the content with the key of the server, not its plain sha256. The path of
  a mounted file is seen by any process of the server in `/proc/<pid>/mountinfo`, and a plain sum
  would let anyone check a guess at a short secret.
- `name` is a name in a list, not a path. The path is always built from the mark. Writing goes
  through a temporary file opened with `O_EXCL | O_NOFOLLOW` and a rename.
- At most 256 KiB per file and 64 files per owner.
- Files are mounted into the container read-only, one by one, at the `target` of the description.
  New content is a new file and a `recreate` or a `change`, which is confirmed.
- A `change` carries whole files, `{name, target, content, secret}`, and its list takes the place of
  the former one: a file that is not in it is no longer mounted. The contents are written beside the
  former ones before the container stops, and the list of the owner is replaced only when the new
  container has passed its check. After a refusal or a failure the former files are all there and
  still belong to the container.
- `content: null` in a `change` leaves a file as the container has it. The service takes the content
  from its own store under the lock, compares it with the mark and writes it beside the others, so
  whoever asks for the change does not need to know it. Before anything stops, the change is refused
  when the container has no file with that name (`containers.refusal.file_missing`), when the stored
  file is gone or differs from its mark (`containers.failed.settings_file`), and when a secret file is
  sent as an open one, with new content or without (`containers.denied.file_secret`): the next read
  would give it out.
- `file.read {id, name}` gives out the content of one file of one container. It gives out no secret
  file: one that was written as secret, or that the description mounts among the secrets, is refused
  with `containers.denied.file_secret`.
- The panel does not keep the content of the files of a single container. The container runs on what
  the service has, a return to the previous version brings other files, and a copy in the panel would
  sooner or later differ from both. The panel reads an open file when its form is opened, and sends
  `null` for every file that is not being changed. The files of a stack are kept with the stack
  (section 17).
- The files a `recreate` brings are written beside the former ones too. When the new container has
  passed its check they join the list of the owner, each in the place of the one with its name. A
  file the description does not mount is not kept.
- While a container is being changed, `file.put` and `file.remove` of its files are refused with
  `containers.failed.in_progress`: the end of the change would replace what they have written.
- The contents of a `change` or a `recreate` that is refused or has failed are dropped as soon as
  the former container is back, and those of one that was cut before its first step as soon as the
  service closes it. What a cut has left before the change was recorded goes before the next one
  that brings files to the same container, or when the service starts for the first time after a
  boot of the server. The container before the last change keeps its files for as long as it can be
  brought back.
- `secret: true` means that no read of the agent gives the content out and that the journal records
  only the size. The file lies on the disk readable by root; there is no encryption here.

The first release has no upload of files into a live volume.

## 9. Ports

The panel states no port rules. The agent derives them from its own records at a start, at a stop
and when the service starts.

The table is `inet keel_containers` with the chains `prerouting`, `output` and `closed`, all of
priority `-310` (before `raw`, before the DNAT of the engine). Rule 1 stands in `prerouting` only,
rule 2 in `prerouting` and `output`, and rule 3 in `closed`, which hangs on the hook `output` too: a
connection the server makes itself goes through that hook, and the DNAT of the engine catches it
there.

1. a packet with a destination in `127.0.0.0/8` that did not come from `lo` is dropped. This closes
   the `127.0.0.1` ports of Docker before version 28, which neighbours on the network can reach;
   Debian 13 has 26.1.5. To be proven on the stand (C6);
2. for every port of an own container on `site_address`, when that is not 127.0.0.1, everything that
   does not come from `panel_addresses` is dropped, the server itself included;
3. a new TCP connection to the port of an own container on `127.0.0.1` or `::1` is refused with
   `reject with tcp reset` while the container does not run. See "The port of a container that is
   down" below.

The table is made from the addresses recorded with each container when it was created, recreated or
adopted, and never from its description and the policy of today: the engine publishes a port where
it was told to at the creation. After a change of `site_address` the ports of the containers made
before stay closed at the old address to everyone but the panel, whether they run or not, and to the
panel too when `panel_addresses` has none of that family. Such a container is not started again
(`containers.failed.address_changed`). Recreating it moves a port without an address of its own to
the new address. A port whose description names the old address stays there and is open to everyone
from then on, for that address is no longer the one for sites; the panel does not ask about it.

Rule 2 also holds for a port that was opened to everyone on an address before it became
`site_address`: neighbours lose it, and get it back when `site_address` moves on.

- **The addresses of the panel are taken only from `agent.yaml` of this server.** Root writes them
  when the server is connected. An empty list refuses publication from this server. The frame of an
  operation has no such fields.
- `site_address` is private or loopback: `10/8`, `172.16/12`, `192.168/16`, `100.64/10`, `fc00::/7`.
  A public address makes the policy fail to load.
- A container is always given an explicit address. The default is 127.0.0.1. A port open to the
  world goes past the site, its certificate and the firewall of the server; the screen asks to
  confirm it and the list shows it.
- A port open to the world stands on one exact address of the server; `0.0.0.0` and `::` are refused.
  The panel learns the addresses from the agent, with the operation `containers.addresses`. Like
  `network.list` it only reads and is always allowed. It answers the addresses the interfaces have
  now, first the public ones and then the private ones, IPv4 before IPv6. A server behind NAT has
  private ones only. When the interfaces cannot be read, the operation is refused; an empty list
  would say that the server has no address.
- The same answer carries `site`, the `site_address` of this server, and `panel_known`, which says
  that `panel_addresses` holds an address of the same family as `site_address`. Without one a port on
  a `site_address` other than loopback is refused. The addresses of the panel are not told.
- Left out are the addresses no port is opened to the world on: loopback, link-local
  (`169.254.0.0/16`, `fe80::/10`), unspecified and multicast ones; `site_address`, where a port is
  seen by the panel alone; and the bridges of the engine: `docker0`, `docker_gwbridge`, the bridge a
  network of Docker names in `com.docker.network.bridge.name` or, when it names none, `br-` with the
  first 12 characters of its number, and the interface Podman names for a network. No other bridge is
  left out for its name, because `br0` or `vmbr0` often has the address of the server itself. For the
  same reason the interface of a network of Podman counts only when Podman makes it: with `macvlan`, or
  a bridge in the mode `unmanaged`, it is one of the server.
- The address is recorded with the container. When it goes from the server later, the engine cannot
  take the port there, and the container does not start until the port is closed to the world.
- Therefore `update.start`, `recreate`, `change`, `update.revert` and `adopt` are refused with
  `containers.failed.address_gone` before anything stops when a port open to the world would stand on
  an address no interface of the server has, and the step that stops the container asks once more.
  Only the ports of the new container are asked about, so closing or removing the very port that lost
  its address goes through. When the interfaces cannot be read, such a change is refused too
  (`containers.failed.addresses`).
- `create` asks the same before anything is made. A single container is created with its ports
  closed to the world, but a service of a stack may ask for an open one (section 17), and the address
  may be gone between the look at the stack and its turn in the list of steps.
- Service ports are closed on every address: 22, 25, 53, 80, 443, 1500–1502, 2375, 2376, 5432 and
  everything below 1024. Any other port is refused only when a listener is in its way.
- A listener is in the way when it has the same number, the same protocol and an address the two
  share: the same one, or one that stands for every address. `0.0.0.0` covers every IPv4 address and
  `::` covers all of both families, because the kernel does not tell whether it takes IPv4 too.
- Before `update.start`, `recreate`, `change`, `update.revert` or `adopt` stops a container, its own
  listeners are left out of the list: exactly the pairs of address and port the engine names for it,
  not every listener with the same number. What remains is what the new container finds when it
  starts, and the former one if it has to return. When either would find its port taken, nothing is
  stopped. The step that stops the container asks once more, because the service may have come back
  long after the request. The ports of a foreign container are the ones the engine names, on every
  address too. A container in the network of the server is a violator, and its `adopt` is refused
  before the ports are looked at (`containers.denied.violator`).
- The rules of a new port are laid before the new container is created and those of the former one
  stay beside them, so at no moment is a port open wider than its container asks.
- Podman takes the ports of a container as soon as it is prepared, in the state `initialized`,
  before it runs. A listener found then is the container itself and not a neighbour. A prepared
  container is stopped without waiting: nothing runs in it yet. The previous container that a
  failed `update.revert` left prepared is stopped too, so that the current one finds its ports
  free. When the answer to that stop is lost and the container is still prepared, it is stopped
  again, with the pauses of section 11. If the engine has answered and the container keeps its ports
  all the same, the way back goes on without it and the operation ends with an error; it is not
  removed.
- The agent never touches foreign ports or foreign tables: SSH or port 1501 cannot be closed through
  Keel.

### Changing the ports of a container

The ports of a single container of Keel on the server of the panel are added, changed, opened, closed
and removed in the panel (`containers.container.port.*`, section 19). The ports of a service of a stack
are in the file of the stack, and those of a container somebody else made are not touched.

- A new port is always TCP and stands on `127.0.0.1` of the server of the panel. For another server the
  panel sends a port that is closed to the world, a new one or one just closed, without an address, and
  the agent puts it on its `site_address`. Opening it to the internet is a step of its own: the port
  moves from there to one address out of those the agent tells of at that moment. The panel refuses
  every other address, and `0.0.0.0`, `::`, a loopback and a multicast one even if the agent named it.
  Closing brings the port back to where a new one stands. A change of the numbers keeps the address, and
  a port of another server that has none is sent without one again.
- A port is open or closed by where it stands and not by a rule of nftables. The engine writes the
  address into the container, so it holds without Keel, after a restart of the server and with any
  firewall, and the list shows what the engine does. A port behind a rule would be open to everyone for
  as long as the rule is missing.
- The engine cannot change the ports of a container there is, so every change is the operation
  `containers.change`: the container is made again with the same settings and does not answer for a few
  seconds. It is started even if it was stopped. If the new one does not come up, the former one returns
  with the ports it had, and the operation ends as failed. `.edit` with the numbers the port already has
  changes nothing and is refused on `serverPort` (`containers.container.port.error.same`).
- One former version is kept for a return, and after a change of ports it is the container as it was
  just before, with its former ports. The version kept until then goes away; the forms say so.
- A return may therefore open a port to the internet that was closed since. The confirmation of
  `containers.container.revert` comes from `containers.container.revert.preview`, which asks the agent
  for the ports and warns when the previous version has a port away from loopback that the present one
  has not, by address, number and protocol. The confirmation then sends `open: true`. Without it the
  return is refused under the lock of the server with `containers.container.error.revert_opens` and the
  addresses, so a caller of the API has to say it too. When the agent does not answer, the confirmation
  does not open.
- The panel takes the ports from the agent (`containers.get`) before the transaction and sends back the
  whole list with one port changed. What a caller sends in their place is refused, and so is a change
  when the container has been made again since (`containers.container.error.ports_changed`). When the
  agent does not answer, its refusal is passed on and no operation is put.
- A change that was cut short is finished under its number: the panel asks the server what became of the
  order and does not give it a second time.
- A UDP port can only be removed.

### Changing the settings files of a container

The settings files of a single container of Keel on the server of the panel are added, changed and
removed in the panel (`containers.container.file.*`, section 19). The files of a service of a stack are
in the file of the stack, and a container somebody else made has none.

- One change is one file: the panel sends the whole list with the content of that file and `null` for
  the others (section 8). It is the same `containers.change` as for the ports, with the same few seconds
  without an answer. The container is started even if it was stopped, and the former one returns with its
  files when the new one does not come up.
- One former version is kept for a return, and after a change of a file it is the container as it was
  just before. The version kept until then goes away together with its files; the forms say so.
- A return brings the files back as they were in the previous version, an old secret included. A key
  that was replaced because it had leaked is in use again after a return; the confirmation says that
  the files return.
- The content of a secret file is not shown, and its form opens without asking the agent for it. An empty
  field in the form keeps it. An empty field of an open file makes an empty file. A secret file does not
  become an open one: remove it and add another.
- When a change of a file is saved, the panel asks the agent for the container and for the content of the
  file at the same time, to refuse a change that changes nothing. The agent refuses the content of a secret
  file. Without the content there is no comparison and the change goes on.
- The key of a file has the version of the container it was read from. A form that was open while the
  container was made again is refused with `containers.container.error.ports_changed` and does not write
  over the change of somebody else.
- The new content, of an open file too, waits sealed beside the operation (section 19) and is in no
  answer, audit record or error. When it is gone before it was sent, the operation fails with
  `containers.container.error.no_content` and the agent is not asked: `null` in its place would end as a
  success that changed nothing.

### The port of a container that is down

nginx passes the requests of a site to `127.0.0.1:<port>` of its container (section 18), and any
user of the server may take a port from 1024 up. While the container is down, the process of a
customer could stand on its port and answer the visitors of somebody else's domain, so rule 3
refuses the port.

- Refused are the ports of every own container that does not run, whether a person has stopped it,
  it has fallen or it waits for its start, and the ports of one that an operation stops, restarts or
  replaces. The ports a container has left by a removal, an update, a `recreate`, a `change` or a
  way back are refused for 10 minutes more; they are kept in `vacated.json` (section 11).
- A port stays open while a container that runs has it, an own or a foreign one. A port another
  container has got meanwhile is therefore opened by its start.
- The engine never restarts an own container: its restart policy there is `no`, also after `adopt`,
  which makes the container anew. A foreign container has no record, so its ports are never refused
  for its own sake. When a person has given an own container another policy with `docker update`, the
  engine calls it `restarting` between a fall and the next start, and then its port stays open.
- The rule stands before the container is stopped, because it refuses only the packet that opens a
  connection: the live requests end within the usual grace period, and no moment is left between the
  end of the listener and the rule. New requests get an error of nginx from then on. When the engine
  refuses the stop or the removal and the container goes on running, its port is opened again at
  once; when the engine does not answer at all, the nearest pass that gets an answer does it.
- At a start the ports are checked, the engine starts the container, the container runs and then the
  rule is lifted. The rule refuses connections and not listeners, so it is not in the way of the
  engine. The service does the same with a fallen container, so its port is refused no longer than
  the pause before the start and the start itself take.
- The rule acts before the engine does. With `userland-proxy` the listener is the proxy of Docker;
  without it, and with netavark, the address is replaced in `nat output` at priority `-100`. From
  outside nothing gets here: rule 1 drops `127.0.0.0/8`, and the kernel drops `::1`. To be proven on
  the stand (C6).
- Every pass of the service begins with the rules and starts the containers after them, the first
  one after a boot of the server too. A pass follows the fall of a container by about a second and
  another pass by 30 seconds at most. The engine is asked what runs, so a container with
  `want: stopped` that a person has started past Keel is opened by the nearest pass. When the engine
  does not answer within a few seconds, the records alone decide: a container with `want: running`
  and without an open operation is taken for one that runs, and the others are refused.
- The ports of an own container are those of its record. The ports of a foreign one are those the
  engine lists. Podman lists only the first port of a published range, so when a port to be refused
  could lie in such a range, the ports are taken from the description of that container. When the
  description cannot be got, the ports that could lie in the range are not refused until the next
  pass. While a record cannot be read, every foreign container of Podman is asked for: the port left
  in the sets for that record may lie in its range, and no record says so.
- The chain `closed` has two rules, one for each address, and their ports lie in the sets
  `closed_ip` and `closed_ip6`. A record that cannot be read does not freeze the ports of the
  others: only this chain and these sets are changed then, by the records that can be read, and the
  other rules stay. A port that is not the current one of a readable record, that no container that
  runs has and that `vacated.json` does not name is left in the sets, so the port of the container
  with that record stays refused if it was refused before. If it was open, or the table has been
  emptied meanwhile, it stays open until the record is readable: nothing else says which port it is.
- When another program listens on the port of a container that does not run, the container has the
  problem `containers.failed.port_held` with its name and the address, and the log of the service
  says so once. The program is not reached on 127.0.0.1, and the container does not start until the
  port is free.
- An update of Keel cuts nobody off by itself. The first pass that has no `spared.json` yet and gets
  an answer of the engine writes there the ports of containers that do not run and that another
  program listens on. They stay open for as long as they are there, so that program does answer the
  visitors of a site that is published on the port. The container has a problem of its own for this,
  `containers.failed.port_answered`, which says so and what to do. The file is written before the
  rules, so a break in the middle neither loses an exception nor makes another pass the first. Once
  the file is written, no later pass adds an exception: a fallen container and a quick program would
  be enough to get it. Until then the pass stays the first one, and what it finds holds without the
  file. It is not written while a record cannot be read, while the ports of a foreign container are
  only guessed, or when the disk refuses it.
- An exception ends when the port is free or the container runs; from then on the port is refused
  like any other. It also ends when the container is removed or gets another port, and then the port
  is not refused for 10 minutes: the program has answered there all along, and the problem itself
  advises these two ways out.
- A failure beside the rules does not hold them back. When it is not known who listens and there is
  no `spared.json` yet, nothing is refused and the next pass is the first one again; later the
  exceptions stay as they are, and every other port of a container that does not run is refused. A
  `spared.json` that cannot be read holds no exceptions and is written anew. One that cannot be
  written is told of in the log, and the rules are laid as they were worked out.

What this does not cover:

- A program that takes the port between a fall and the pass gets the requests of that time. It is
  about a second, and longer while another operation holds the lock of the state. The same goes for
  the time after a `flush ruleset`, until the next pass.
- The service is ordered before the engine but neither before nginx nor before the processes of the
  users. At a boot nginx may answer already while the ports are still open: those of stopped
  containers until the service is ready, those of containers with `want: running` until the engine
  answers and the first pass has asked it.
- While the service is stopped, the rules stay in the kernel as they are. A container that a person
  starts past Keel is refused on 127.0.0.1 until the service is back, and the port of one that falls
  stays open.
- A container in the network of the server (`network_mode: host`) publishes no ports, so nothing is
  known of the ones it listens on: when one of them is the port of a container that does not run, it
  is refused.
- The rule does not ask who listens. A program of one's own that takes the port of a stopped
  container later is not reached on 127.0.0.1 either, until the container is removed or gets another
  port. This is why `containers.create` without `start` is refused as well when a listener that is no
  container has the port.
- UDP ports are not refused: a site is reached over TCP only, and a refusal by number would also hit
  the answers to a local program that happens to send from it.

## 10. Images, registries, labels

- **Foreign passwords.** A Podman service that is given no credentials takes its own file under
  root, and the panel would download a private image of somebody else. Keel therefore talks not to
  `podman.socket` but to a service of its own, `keel-podman.service`: the same storage, the socket
  `/run/keel-containers/podman.sock` with mode 0600 owned by root, `REGISTRY_AUTH_FILE` pointing at
  an empty file, `KillMode=process`. To be proven on the stand (C7). Docker does not read the file
  of a client.
- **The name server of Podman listens on port 1003.** `aardvark-dns` wants port 53 of the gateway of
  every network, and BIND takes that port on a new bridge first, so on a server with a DNS server no
  container would start. `/etc/containers/containers.conf.d/10-keel.conf` sets `dns_bind_port`
  to 1003; Podman redirects port 53 of the gateway there, and containers notice nothing. The file is
  for all of Podman and not for `keel-podman.service` alone: root has one name server for the whole
  server, its port is fixed when it starts, and a `podman restart` from a console must name the same
  one. A port below 1024 cannot be taken by a user of the server, and a published port is never
  below 1024. The file overrides a `dns_bind_port` a person has set in
  `/etc/containers/containers.conf`: a value of one's own goes into a file of `containers.conf.d`
  with a name after `10-`. `keel containers setup` writes the file before the services start, and
  `keel-containers.service` writes it when it starts, before it reports ready; `keel-podman.service`
  is then restarted if it runs. While a name server runs on another port nothing is written, and a
  file written at that very moment is taken back: the port changes at the next start of the server.
  One window stays open: a Podman that has read its settings before the write and starts the name
  server after the second look puts it on the old port, and the names of new containers are not
  found until the server starts again. `keel-containers.service` is ordered before
  `podman-restart.service` as well, so at a start of the server that one reads the new port. Podman
  of an ordinary user reads the same file. Only the name server of root puts the change off, or any
  user could hold it up; the users whose name servers run on another port at the write are named by
  the setup and in the journal, because their containers lose their names until they are restarted.
  `uninstall.sh` leaves the file. The rules of section 9 do not touch this traffic. A firewall of
  the server that lets the containers reach port 53 of a gateway and drops the rest has to let them
  reach 1003.
- A registry password arrives with the operation and goes to the engine in a header. It reaches
  neither the disk nor the journal. The panel keeps it sealed.
- When the panel checks a registry, the password goes only to the registry itself, to the address of
  a known public registry, or to the host the administrator named in `login_host`, port included.
  Any other address is refused by name, and a changed host or `login_host` asks for the password
  again. Redirects are never followed, so the digest of an image in `registry.k8s.io`, which answers
  307, is not available.
- `registries: any` is the default: a list does not stop anyone from taking a bad image out of an
  open registry. Whoever wants to narrow it writes a list of names. The addresses `127/8`,
  `169.254/16` and `::1` are always refused, and so is HTTP without TLS. The panel itself also asks
  nothing of the addresses where clouds keep the metadata of a server, whatever name leads there.
- An update works with a digest that has already been downloaded. A tag serves only to find a new
  one.
- **Labels are allowlisted:** `com.docker.compose.project`, `com.docker.compose.service`,
  `org.opencontainers.image.*` and the name prefixes listed in `labels` of `agent.yaml`. The agent
  overrides every other label of the image with an empty value; to be proven on the stand (C8). The
  labels `io.containers.*` and `PODMAN_SYSTEMD_UNIT` are not allowed even through `labels`.
- Variables such as `VIRTUAL_HOST` are not blocked: a foreign proxy may publish a site from them. It
  gives no root, and the screen warns.

## 11. State of the agent and the service

`/var/lib/keel-containers` is `root:root 0700`; writes go through a temporary file and `fsync`.

| Path | Contents |
|------|----------|
| `containers/<number>.json` | the full engine id, name, stack, the description without secrets, `want: running` or `stopped`, the range of numbers, files, the addresses its ports were published on, the previous container and digest |
| `next.json` | the number of the next container and the place in the ranges to look from. Numbers are never given twice |
| `touched.json` | the volumes and folders of section 6 |
| `ops/<op>.json` | the operation, the mark of its arguments, the step, the outcome. Kept for 7 days |
| `leads/<op>` | a file that whoever carries out an operation keeps locked with `flock` until the end |
| `vacated.json` | the TCP ports on `127.0.0.1` and `::1` that containers have left and until when each is refused (section 9), the latest 1024. If it cannot be read, it counts as empty and is written anew |
| `spared.json` | the ports the first pass has left to the programs that listened on them (section 9). It is there from the first pass on, mostly empty |
| `watch.json` | what the service keeps: the boot it has seen, the containers it still has to start after that boot, the problems it found |
| `files/` | section 8; `files/<owner>/index.json` says which name of the owner is which file |
| `key` | 32 random bytes, `0600`: the key of the marks of section 8 |

- `key` is made once, with the directory. If it is gone, the agent stops and says so: a new key would
  make every recorded file and operation look changed.
- A record that cannot be read stops the making of containers and the giving out of ranges, with the
  name of the file: a range that is taken must not be given again because its owner is unreadable.
- "Made by Keel" and the operation number live here and not in a label, which an image can carry.
  The name of a container gets the tail of the operation number before the record is written, so a
  break in the middle is recognised: the agent finds the container and completes the record or
  removes it.
- A repeat with the same `op` and the same arguments gives the earlier outcome; with other arguments
  it is refused.
- When the engine and the state have parted (a restore, a manual `docker rm`), records without a
  container are shown and create nothing by themselves.

### The service

`keel-containers.service` runs as root from the same binary, without a socket and without a network.
It, and not the restart policy of the engine, decides what starts after a reboot.

- It is ordered before the engine by systemd (`Type=notify`): it sets the rules of section 9,
  reports ready, then waits for the engine and starts what has to run through section 7. What
  a person stopped it does not start.
- Every 30 seconds it starts what failed with `want: running`, with a growing pause and a problem
  after five failures in 10 minutes, puts the rules back and completes unfinished updates.
- The engine restart policy of own containers is `no`: with any other the engine would bring a
  failed container up past section 7. Only the service does it. It listens to the events of the
  engine (`/events`) and starts what failed with `want: running` through the check, after pauses of
  1, 2, 5, 10 and 30 seconds; the pass every 30 seconds remains as a backstop. The service carries
  out the `restart` field of the description (`no`, `on-failure`, `always`). Foreign policies are
  not changed. Docker carries them out itself. Podman has nobody to do it after a reboot unless
  `podman-restart.service` is enabled, so `containers.get` tells the policy (`restart_policy`) and,
  for a container of Podman that is not own and has one, whether that service is enabled
  (`restarts_at_boot`, null when systemd did not say or when the label `PODMAN_SYSTEMD_UNIT` tells
  that a unit of systemd brings the container up). The page of a container without a record says
  that it will not start by itself only when the answer is certainly no.
- With Podman it loads the AppArmor profile of section 8 before it reports ready, so before the
  engine and the first container. On every pass it reads the revision of the policy in the kernel and
  loads the profile again when somebody else has changed the policy: an update of `apparmor`, a
  reload of it, `aa-remove-unknown`. A profile that is not loaded holds no container: the journal says
  once what follows from it, and the next pass tries again. The profile is never taken out of the
  kernel, not on removal either: the running containers, foreign ones too, would go on without any.
- After a reboot of the server the containers with `want: running` are started, except those with
  `restart: no`: they stay down, their record becomes `want: stopped`, and that is no problem. A
  restart of the engine does not bring them back either. A reboot is recognised by the `boot_id` of
  the kernel.
- Whoever carries out an update holds `leads/<op>` while it works. The service takes over only an
  update that nobody holds, at any step, and does so beside its pass, one update at a time: a long
  stop delays neither the rules nor the containers that failed.
- A restart of an own container whose agent was killed is closed as interrupted on the next pass, as
  soon as nobody holds `leads/<op>`. The container then comes up by the rules of a reboot.
- A change whose agent was killed after it was recorded and before its first step is closed the
  same way. Nothing was stopped yet, so the container goes on and is free for the next operation.
  When the first step cannot be written and the agent lives, the record is taken back at once.
- A way back is refused before the current container stops when the previous one could not start: a
  network, a file or a folder of it is gone, or its ports were published on another address. An
  update is not held up by an old address, it is what brings the new one.
- An update that a reboot has caught at its check starts the new container again and counts the 60
  seconds from the beginning. While the server or the engine is being stopped an ended container
  proves nothing, whatever its exit code.
- An update or a way back that does not go on is tried again with the pauses above and becomes a
  problem after five failures.
- A container that does not start does not hold the others: it gets its own pause. The pass ends
  early only when the engine does not answer or the state stays locked.
- While `docker.service` or `keel-podman.service` is not active the service does not connect:
  `docker.socket` would bring back a Docker that a person has stopped. No container is touched and
  the server has the problem `containers.failed.engine_stopped`. In the first two minutes of the
  service the log says so without a warning: after a boot the engine comes up later than the service.
- When `nft` refuses the rules, the service does not report ready and containers with ports do not
  start. A record that cannot be read leaves the table in place, and only the ports of containers
  that do not run are still kept up to date (section 9).
- While the server shuts down or the engine is being stopped, nothing is started.
- The service is part of `keel-privileged.service`: a Keel update restarts both, and the containers
  run on.
- `uninstall.sh` stops the service, then the own containers, then Podman and the slice, and removes
  the table last. When a container still runs, the table stays. Containers, images, volumes and this
  directory are left, with the commands that remove them.
- The agent and the service share an `flock` on the state directory. A Keel update stops no
  container.
- It is a `.service` and not a timer: a Keel update carries over only `.service` and `.path` units.
- The product contributes an `AgentHold`: a server is not enrolled as a node or let go while Keel
  keeps something there. What holds is every record of a container, a stopped one and one the engine
  has lost included, every container in `keel-containers.slice` without a record, every volume Keel made
  until all engines of the server answer and none of them has it, and a record or a state that cannot
  be read. Networks, images, the folders of stacks and foreign containers do not hold.
- The hold asks Docker and Podman alike, for 7 seconds, and changes nothing: it makes no directory and
  takes no lock. An engine that is active and does not answer holds. One whose unit is not active is
  not asked, because its socket would wake it, and holds only when it is the engine of Keel or when a
  volume Keel made may be in it. Podman that is not the engine of Keel counts only when the server has
  `keel-podman.service` or its socket. Without a section of `containers` in `agent.yaml` a server
  without `/var/lib/keel-containers` is not held, and no engine is asked.

### Updating an image and taking a container under management

The service updates an image, so the panel is not needed once an update has started. The steps are
kept in `ops/<op>.json`: the image is downloaded; the previous container is stopped and renamed; the
new one is created and started; it is healthy for 60 seconds, or answers its health check; `want` is
recorded and the previous container stays until the next update. After a failure, a broken
connection or a reboot at any step the service continues or brings the previous container back.
Unnamed volumes are handed to the new container by name. A rollback does not undo changes to data.

A container the panel creates has its own name as an alias in its network, so its neighbours need
not know the name the engine gave it. An update, a `recreate` or a `change` of a container outside a
stack adds the alias when it is missing. When another container of the network, running or not, has
the name already, a creation is refused with `containers.refusal.name_taken`, and the others go on
without the alias and say so in the journal. In a stack the names are those of its services.

`change {op, id, ports, files}` changes an own container without a whole new description. A list
that is left out stays as it was, one that is given takes the place of the former one, and a request
without both is refused (`containers.denied.no_target`). The agent takes the rest from its own
record and the values of the secret variables from the container itself, as in an update, so the
panel neither knows them nor sends them. The image is the very one the container runs, even when its
tag has moved since. A container of a stack is refused (`containers.denied.in_stack`): its ports and
files are changed in the file of the stack. The contents of the files are in no error, in no journal
and not in `ops/<op>.json`, which holds only the keyed mark of the request. Like any other request,
it has to fit into the 1 MiB line of the agent. A container that was stopped runs after a `change`,
as after an update.

`recreate`, `change` and `adopt` go the same way as `update.start`. In an `adopt` the previous
container is stopped, renamed and written into the state; the new one is checked; if it does not
come up, the previous one returns. The previous one is removed only after a successful check.

Two containers must not write to the same data, so the new container never starts while the previous
one runs. An engine may start a stopped container by itself: Docker does so with `restart: always`
when its daemon starts, and on Podman `podman-restart.service` does it at a boot. Therefore

- before the new container starts, also after a reboot in the middle, a previous one that runs is
  stopped again with its usual grace period; when it cannot be stopped, the change goes back;
- on Podman the start of the new one waits while `podman-restart.service` is being started, when the
  previous one is among those it starts (`always`, `unless-stopped`). It waits for 90 seconds at
  most, so a unit that never ends does not hold the change. Nothing is ordered after that unit,
  because it would hold the whole service then;
- every look at the new container during its check is one at the previous one too. When that one
  runs, the new one is stopped, the previous one gets its name back and the change fails with
  `containers.failed.previous_runs`. A previous one that Docker with `live-restore` or a person
  starts during the check runs beside the new one until the next look. That is usually about 5
  seconds, but it is not promised: one thread carries on all the changes, so a stop in another one
  may take up to 10 minutes, and after an error the next look comes up to 30 seconds later;
- a way back starts the previous container only when the new one is stopped. When the new one cannot
  be stopped, a previous one that runs beside it is stopped, the reason is
  `containers.failed.new_left`, and the service tries again;
- an `adopt` removes the previous container only while the new one runs, or has ended with 0 and is
  not one to run always. A new one that is down is started and checked from the beginning, also
  after a reboot, and when it does not come up the previous one returns. When the previous one is
  gone already, there is no way back and the new one is kept;
- an `adopt` is done only when the previous container is stopped and removed. While the engine
  refuses that, the operation stays open at its last step with `containers.failed.previous_left`,
  which says that the new container is in use, and the service tries again. Between the tries it
  looks about every 5 seconds whether the new one has fallen;
- Keel does not change the previous container, so after a way back it has the restart policy it had.

A paused previous container counts as one that runs: it is resumed and stopped, and after a way back
it runs. A container Podman is still stopping counts so too: Podman calls it `stopping` and not
running, although its processes live until the grace period ends.

## 12. Formats

The address of an engine request is assembled from checked parts with encoding, and the body comes
only from a serializer. An unknown field is refused at every level: `spec` has no `flatten` and no
internally tagged enum, and lists of `{name, value}` without repeats stand where a map would. This
closes the gap that typed operation arguments leave
([06-host.md](06-host.md), "Product operations: AgentOp").

| Field | Format |
|-------|--------|
| `id` | `[0-9a-f]{64}`, only the full one |
| `name` of a container, volume, network, stack, folder | `[a-z0-9][a-z0-9_.-]{0,62}`, without `..`. Volumes and stacks taken under management may also have capitals |
| name of a settings file | `[A-Za-z0-9._-]{1,63}`, not `.` and not `..` |
| `ref` | `<registry>/<path>:<tag>` or `@sha256:<64 hex>`, at most 255 characters. The registry is required (`docker.io/library/nginx`), `[a-z0-9.-]+(:port)?`; a path part is `[a-z0-9]+([._-]+[a-z0-9]+)*`; a tag is `[A-Za-z0-9_][A-Za-z0-9._-]{0,127}` |
| `digest` | `sha256:[0-9a-f]{64}` |
| `shell` | `sh`, `bash` or `ash`; the agent builds `/bin/<name>` itself |
| terminal | always `Tty`, without `Privileged`, `User`, `Env`, `WorkingDir`; 1–500 columns and rows; closed together with the stream |
| path in a container | absolute, at most 1024 bytes, without empty parts, `.`, `..` or control characters; not `/`, `/proc`, `/sys`, `/dev` and not inside the last three |
| folder of the server | `{stack, folder}`, or `{folder}` out of `folders`; there is no path at all |
| variable | name `[A-Za-z_][A-Za-z0-9_.-]{0,127}`, value at most 32 KiB without NUL, 256 variables in all |
| `user` | `number[:number]`, 0–65535, or empty |
| `op` | ULID, 26 characters |

### The description and the engine request

The panel sends a `Spec`: name, image (`ref` and an optional digest), command and arguments,
variables, names of secret files, volumes, folders, settings files, ports (the address from the
policy or an explicit one, the server port, the container port, the protocol), networks with
aliases, memory, CPU, number of processes, `user`, working directory, health check, `init`,
`stop_grace_period`, `hostname`, `read_only`, `tmpfs`, `restart` and labels. The check against the
policy returns every refusal at once, each as a key `containers.refusal.*` with the field and
parameters, never a ready sentence.

The agent adds what it assigns itself (the range of numbers, the paths of folders and files, port
addresses, the name with the operation tail, the slice) and writes the body: `CapDrop: ALL` with the
ten capabilities, `no-new-privileges`, the default profiles left on, the restart policy `no`, the
log limits, the cgroup parent `keel-containers.slice` and, on Podman, `userns: private` with
`idmappings` and `idmap` on volumes.

### The engine client

`keel-containers-engine` speaks to Docker and Podman over the local socket and knows nothing of Keel
or of the access rules.

- It is synchronous over a Unix socket, one connection per request. An answer is limited to 64 KiB
  and 100 header fields and to 16 MiB of body, 4 MiB for `inspect`; going over is an error, not a
  cut.
- The request address is built by one type from parts with percent encoding; a value with control
  characters is refused before anything is sent.
- The API version is agreed once. Docker: from 1.41 to 1.51. Podman: from 5.0, the compatible API
  and the native `libpod` one. Anything older is refused.
- A registry password travels only in `X-Registry-Auth` and reaches neither debug output nor errors.
- Errors distinguish a request that was not sent from an answer lost after sending. The text of the
  engine is cut to 500 characters.
- A log frame over 1 MiB is an error, a line over 16 KiB comes in pieces. An error inside the stream
  of `pull` fails the call although the status is 200.
- A page of a log may end inside a line, or before its end is written. The place the page gives keeps
  how much of that line was shown, one line for each of the two streams, and the next page goes on
  from there. While the container runs, the rest is given up, and the line marked as cut, when the
  other stream is more than a minute ahead of it. The last line of a stopped container is shown as it
  is, with or without a line break. When the first page begins in the middle of an unfinished line,
  the next one may repeat a part of its text.
- A page of a log holds at most 1 MiB of lines, measured as they are sent: in JSON, with the escapes
  and the other fields of every line. Beyond that come only the frame of the answer and at most one
  empty line marked as cut for each stream. A single line that is longer than a page by itself is cut
  at a whole character and marked, and the next page goes on after it.
- The connection of an open terminal is handed over to the agent with the bytes that came with the
  head of the answer. From there none of the limits of this client apply to it.

### The terminal between the panel and the agent

`containers.terminal` opens a stream ([06-host.md](06-host.md), "Product operations: AgentOp"). It
takes `{id, shell, size: {columns, rows}}` and answers with an empty object. A refusal comes before
the stream: `containers.failed.no_shell` for an image that does not have the shell,
`containers.failed.shell_late` for a shell that did not start within 5 seconds. The stream carries
frames, their numbers are big-endian:

| From | Frame | What it is |
|------|-------|------------|
| the panel | `0`, length `u16`, bytes | what is typed |
| the panel | `1`, columns `u16`, rows `u16` | the size of the window |
| the agent | `0`, length `u16`, bytes | output, 1–65535 bytes |
| the agent | `1`, reason `u8`, code `i32` | the end: one frame, the last before the end of the stream |

The reasons are 1, the shell has ended, with its code; 2, the container has stopped; 3, the engine
does not answer or does not know the code; 4, the panel sent bytes that are no frame. The code is 0
for all but the first. A stream that ends without such a frame means that the agent is gone.

- Each terminal is one task in the runtime of the agent and one thread that waits to close the
  shell. The two directions do not wait for each other. Nothing is queued: besides the buffers of
  the sockets the agent holds one piece of output, at most 16 KiB, and one frame of what is typed.
  So a shell that prints without end waits for the panel, and a long paste waits for the shell.
- A new size goes to the engine beside what is typed, one at a time, and of the sizes that come
  meanwhile only the last follows. An engine that does not answer holds up neither the typing nor
  the end of the terminal.
- Opening holds the lock of the changes, so the engine has 10 seconds to answer each of the requests
  that create and start the shell. When the answer to the start does not come in time, the terminal
  is refused, but the engine may still start the shell later. Such a shell has nobody at its
  terminal and stays until its container stops.
- Silence does not end a terminal: the agent does not limit it, and the panel counts the 30 minutes
  without typing (section 19). Output the panel does not take for 120 seconds ends it. The kernel
  gives up a browser after 90 seconds, so it is the first to do so.
- When the panel closes the stream, takes no output or sends bytes that are no frame, the shell gets
  a hangup and 5 seconds later a kill. That the panel is gone is noticed within a second even while
  the shell takes no input.
- When the output ends, the agent asks the engine about the shell and the container, again and again
  for 5 seconds while there is no code yet. Each question has 5 seconds of its own for an answer,
  and the first that gets none is reason 3. A container that does not run, or was started again
  since the terminal opened, has stopped. A shell that was killed waits 2 seconds for that answer,
  because the engine learns of the end of the shell before the end of the container.
- One agent keeps at most 32 terminals; the next one is refused with `containers.failed.terminals`.
  A place is free again once its shell is closed.
- An agent that is told to stop, as an update does, closes the shells of all its terminals at once,
  each with a hangup and 5 seconds later a kill, and waits for that before it exits. A question to
  the engine that hangs does not delay the shells, only the exit of the agent, like any operation
  that runs.
- An agent that is killed closes no shell. The shell stays in the container, on Podman and on Docker,
  until the container stops. Nobody can come back to it, and nothing looks for it.
- A restart of `keel-containers.service` or of the agent does not restart the container.
- What is typed and shown gets neither into the journal nor into errors.

`hack/containers-stand/checks/80-terminal.sh` checks this on Podman and on Docker 26.1.5 with
`keel-privileged.service` as a release ships it, except the limit of 32, the 120 seconds and all that
needs an engine that does not answer.

## 13. Limits of a server

- Own containers live in `keel-containers.slice` with `memory_max`, so they cannot push the virtual
  machines and the database out of memory.
- `min_free` is measured where the images really are: `DockerRootDir`, `/var/lib/containerd` for
  Docker 29 with the containerd store, the `GraphRoot` of Podman. Images are removed only by a
  button.
- Logs: Docker `json-file`, 10 MB in 3 files. Podman `k8s-file`, one file of 30 MB: `max-file` needs
  conmon 2.2 and Debian 13 has 2.1.12. To be proven on the stand (C9).

## 14. Neighbours on the server

Keel writes its own nftables table, the port of the name server of Podman (section 10) and, into the
kernel alone, the AppArmor profile of Podman (section 8). It does not change foreign rules or the
settings of Docker; it shows the cause and a ready line.

| What | What happens | What Keel does |
|------|--------------|----------------|
| Docker and KeelVM machines | Docker, when it turns forwarding on itself, forbids foreign forwarding, and the network of the machines may stop | installs Podman on a KeelVM node and shows the problem when it is there; to be proven on the stand (C13) |
| Docker 29 with nftables | the mode is experimental and leaves forwarding alone | works with both |
| a port past the firewall | a published port goes around ufw | 127.0.0.1 by default; ports open to the world are listed |
| 127.0.0.1 | before Docker 28 neighbours on the network see it | closes it with its own rule (section 9) |
| the profile `crun` of Debian | the processes of a container of Podman cannot signal each other | leaves it as it is and loads the profile of Podman with two more rules (section 8) |
| ports 80 and 443 | held by nginx | does not give out busy and service ports |
| disk | images and logs grow without limit | a log limit, a reserve of free space, cleaning only by a button |
| memory | containers can push out machines and the database | one limit for all own containers |
| Docker and Podman together | containers of Podman may lose the network | manages one and asks which |

## 15. The section of `agent.yaml`

The section is `policy.products.containers`. At the top level the policy does not load, and the
whole agent stops. Unlike the sections of the products that the release ships
([06-host.md](06-host.md)), this one is written on the server by `keel containers setup`.

```yaml
policy:
  products:
    containers:
      drop_in_prefix: keel-containers-
      classes:
        containers:
          engine: auto
          shared_ids: refuse
          stacks: /srv/containers
          folders: {}
          site_address: 127.0.0.1
          panel_addresses: []
          memory_max: 8GiB
          min_free: 10GiB
          id_range: { from: 700000000, to: 968435455 }
          site_users: { from: 100000, to: 165535 }
          registries: any
          labels: []
          trusted_networks: []
          allow: []
```

| Key | Meaning |
|-----|---------|
| `engine` | `auto`, `docker` or `podman`; with both installed one must be chosen |
| `shared_ids` | `refuse`, or `accept`: Docker without `userns-remap` is then allowed and the panel counts as equal to root |
| `stacks` | the root of the directories of stacks |
| `folders` | named directories of the server, for example `app-data: /opt/app/data` |
| `site_address` | the private or loopback address that published ports are bound to |
| `panel_addresses` | on a remote server the private address of the panel server |
| `memory_max` | the memory limit of all own containers together |
| `min_free` | the free space below which images are not downloaded |
| `id_range` | the user numbers given to containers |
| `site_users` | the user numbers of the accounts of the sites, a copy of `uid_range` of the policy; the only key without a default: a section without it does not load |
| `registries` | `any`, or a list of registry names |
| `labels` | further label name prefixes that are kept |
| `trusted_networks` | networks that do not taint |
| `allow` | only `cap:<name>` with `SETFCAP`, `NET_RAW`, `AUDIT_WRITE`, `IPC_LOCK` or `SYS_NICE` |

`keel containers setup` writes `site_users` and corrects it when `uid_range` has changed; a policy
without `uid_range` is refused. The service compares the two when it starts, and a difference is the
problem `containers.failed.site_users` of the server, which names that command.

A folder of a violator above the roots of `stacks` and `folders`, such as `/` or `/srv`, taints
nothing (section 6): root who relies on those lists accepts this.

Privileged containers, the engine socket, devices and the network of the server cannot be turned on
in the first release in any way: such a container is started by hand, and Keel shows it as a
violator.

**Who writes the section and installs the engine.** `keel containers setup`, run by root on the server
or by a job of the root agent that the panel asks for ("Installing containers" in
[06-host.md](06-host.md)). It installs Podman from Debian when there is no engine, adds the section (a
copy of the previous file, a check by loading the policy, then the replacement), asks about `shared_ids`
when it finds Docker, and sets up the services. The installation of a remote server runs the same. In a
job the worker of the agent installs the packages itself, and the command, which finds them there, does
the rest; without a terminal it asks nothing and `shared_ids` is `refuse`. The panel gives the name of
the program and nothing else, `software` of the policy decides whether it may, and nothing is added to
`packages.allow`. `--check` shows what would be changed. A repeat changes only what is missing; every
setup ends with a restart of a running `keel-privileged.service`, so one cut short is made good. The
section is put in as text, so every other byte of the file stays; a file laid out in another way is
refused with the lines to add by hand. Every refusal that can be known beforehand comes before the first
change; for that the new text of the policy is loaded from a copy in `/run`, which is removed again,
also with `--check`.

Every run without `--check` holds an exclusive `flock` on `/run/keel-containers-setup.lock` from its
first look to its end, the questions included. A second one, by hand or by a job, says that it waits,
and reads the policy only when its turn has come; a job waits for at most the 5 minutes its command has.

**Answers without a terminal.** The keys are `--engine=docker|podman`, asked when both are installed,
and `--shared-ids=refuse|accept`. With both engines and no `--engine` the setup takes Podman and says
that the panel does not show the containers of Docker; root changes that with `engine: docker` in the
section. Without `--shared-ids=accept` the answer about Docker is `refuse`.

**A section that is there already.** The setup changes two values in it and nothing else:
`site_users`, and `shared_ids` when `--shared-ids` says otherwise than the file, with the same copy
of the previous file and the same check; an answer in quotes is replaced by one without them.
`accept` is written only when a running Docker itself says that it has no `userns-remap`. With one
that has it nothing is shared, and of a Docker that is stopped or does not answer it is not known:
both get `refuse`, whatever the key says. For Podman the key `--shared-ids=accept` changes nothing,
and the setup says so. An `accept` that is there already stays until `--shared-ids=refuse`. Another
`--engine` than the one in the section is refused.

**The check for a program.** `keel containers setup --check --json` asks nothing and prints one line
of JSON of at most 16 KiB to the standard output; remarks go to the standard error. `--json` without
`--check` is not accepted.

| Field | Meaning |
|-------|---------|
| `engine` | the engine that would be used, `docker` or `podman`; `null` when the setup refuses before it is chosen |
| `found` | the engines that are present |
| `version`, `containers` | of `engine` when it is present, or of the only engine found when none is chosen; `null` when that engine does not say, for example a stopped Docker, which is not started |
| `sharedIds` | `shared_ids` after the setup; `null` when the setup refuses before it is known |
| `separateIds` | `true` when the engine gives containers user numbers apart from those of the server: Podman always, Docker with `userns-remap`; `false` for any other Docker; `null` when Docker does not say or no engine is known. With `engine: docker` and `sharedIds: refuse` the panel creates containers only when this is `true`. It is filled with a section that is there already too |
| `other` | the engine that is present and would not be used |
| `packages` | what would be installed |
| `changes` | the lines the text form prints as "to do" |
| `refusal` | `null`, or `key`, a fixed word, and `detail`, the message with the lines to write or the command to run; `packages` and `changes` are then empty |

The keys are `policy` (the policy does not load), `policy_not_plain`, `policy_layout`, `new_policy`
(the changed policy would not load or would read otherwise), `section`, `no_uid_range`, `two_engines`
(the section leaves the choice open), `other_engine`, `not_debian`, `no_docker`, `open_storage`,
`no_storage` and `name_server`. The exit code is 0 with a refusal too; another code means that the
check itself broke, for example because a file, the copy of the policy in `/run` included, cannot be
read or a program does not run.

The check changes nothing on the server, and `podman info` would: it makes the storage of a Podman
that has never run, and after a reboot it renews the state Podman keeps of its containers. So the
version comes from `podman --version`, and the containers are counted in the lists that Podman keeps
in its storage.

**Who says where the ports for sites stand.** `keel containers address --site <address>
--panel <address>[,<address>…]`, run by root on the server. It writes `site_address` and
`panel_addresses` and nothing else; no operation of the panel does, or a break-in into the panel would
open the ports of the server.

- Refused before anything changes: a `--site` that is neither private nor loopback, or is not on an
  interface of the server; a `--panel` that is not private; a `--site` other than loopback without
  `--panel`, or with none of its family; a policy that does not load or has no section. The address
  of the server itself is a valid `--panel`: the server of the panel is such a one.
- `--site=127.0.0.1` is the way back. Without `--panel` it leaves `panel_addresses` as they are.
- The file is replaced the way the setup does it: the new one is loaded and compared before it takes
  the place of the old one, which is kept as `agent.yaml.before-containers`. Every other byte stays. A
  class in braces, a list over several lines or an anchor is refused with the lines to write by hand.
- Then `keel-containers.service` and `keel-privileged.service` are restarted, those that run; the
  second brings up the first, and when it still does not run the command says so. A repeat
  says "nothing to change" and restarts nothing; so after a run that was cut between the two, or lines
  written by hand, they are restarted by hand. `--check` shows what would be changed.
- When `--site` becomes another address than loopback, a port already open to everyone on it is closed
  to everyone but the panel, and the command says so (section 9).
- When the address was another one than loopback before, the command warns of the containers whose
  ports for sites stand there: they keep them while they run, for the panel alone or, when `--panel`
  has none of that family, for nobody, and do not start again once they have stopped, until they are
  recreated. A port whose description names the old address is then open to everyone there.

Podman 5.4 of Debian makes its storage, `/var/lib/containers/storage`, with the mode 0755, and the
agent does not work over an open storage. The setup makes it before the first start of Podman, or
closes an open one, as `root:root 0700`, when the storage holds no container, image or volume, or
when it installs Podman itself and this is the usual place. An open storage in use is left as it is:
the setup stops before any change and prints the `chmod` to run. It also stops there when somebody
else can write to a directory above a storage that is still to be made, and when the storage or a
directory above it is a link that leads nowhere, for example to a disk that is not mounted: both are
`open_storage`.

Where the storage is Podman itself says when it has run since the boot, so that the question changes
nothing, and right after its installation, before the policy is written. Of a Podman that has not
run or is still to be installed the setup reads `graphroot` in `/etc/containers/storage.conf` or,
without that file, in `/usr/share/containers/storage.conf`, and takes the usual place when neither
names one or the name is empty. It understands a line `graphroot = "/the/folder"` under `[storage]`;
a file that mentions `graphroot` in any other way outside a comment line is refused as `no_storage`,
with the name of the file. So the folder is looked at before Podman is installed. When it is another
one than the usual, is open and holds anything at all, the setup refuses with `open_storage` and
does not close it: the files may be somebody else's. When Podman names yet another folder after its
installation, that one is closed only while it holds no container, image or volume.

`keel containers setup --close-storage` does this one step and nothing else: it makes or closes the
storage by the rules above and touches neither the policy nor the packages nor the services. It takes
no other key. A job runs it before apt-get when Podman is among the missing packages. Otherwise the
setup would find a Podman that is there already, and an open storage with data in it, left by a Podman
that was removed, would be refused after the installation though the check had promised to close it.
When Podman turns out to be there after all, the rules of a present Podman hold: an open storage in use
is refused and left as it is.

Once the service runs, the setup looks at the storage the service names. The service does not mend
it either: it starts nothing and shows the problem `containers.failed.open_folder` of the server
with the same command.

The question it asks about Docker: the user numbers of containers and server are shared; may the
panel create containers? A break-in into the panel then equals root on this server. "Yes" writes
`shared_ids: accept`. "No", the default, leaves viewing, logs, start and stop. The other ways are
`userns-remap` on an empty Docker, or Podman. A stopped Docker is not asked, because a connection to
its socket would start it: the setup says so and writes `refuse` without the question. Root starts
Docker and runs the setup again with `--shared-ids=accept`.

## 16. Servers

The panel server is present from the start. A remote server is connected with one command run by
root on it, which installs the agent; the server connects to the panel itself and needs no open
port. The code works once and expires. The command prints a fingerprint, and the administrator
compares it with the one on the screen before confirming the server.

- **Keys.** The key of a server is born on it and never leaves it. The key of the certificate
  authority and the registry passwords are sealed in the database of the panel. After a break-in
  into the panel the authority is replaced and the servers are connected again. After a break-in
  into a server it is revoked and the passwords that were sent to it are changed.
- **Connecting.** The nodes, the keys and the certificates belong to the module `cluster`
  ([13-cluster.md](13-cluster.md)); here is one row of `containers_server` per node.
  `containers-servers` finds `dyn ClusterNodes` when the panel starts and does not name `cluster` in
  `requires`: in a binary without it `containers.server.create`, `.invite`, `.approve` and `.reject`
  answer `containers.server.error.only_local`. `.create` takes either `name`, and calls
  `cluster.node.invite` in the same transaction, or `node`, a usable node another product has
  connected: then there is no key and the command is `keel containers setup`. The key and the command
  are `once` fields. `.invite` issues a new key for the same row and the same node, `.approve` takes
  the fingerprint the administrator compared, and `.reject` refuses the server that is waiting. It
  also removes the row of a server that was never approved, unless a stack is kept for it; when its
  invitation has run out there is nothing to refuse and the row is all that goes. The node keeps its
  name, so `.create` with the name of a node that was never approved, waits for nobody and has no row
  here issues a new key for that node, if containers are all it was invited for. An invitation for
  another product is left alone and the answer is `cluster.node.error.name`. All of them
  are of the level `admin` and take the number of the row; the number of its node is written once and
  never changes, since an operation under way does not record it.
- **What the node allows.** Only a server whose node is `active` and not in doubt is read and changed.
  The rest is the state of the row: `new` while it is invited, `pending` while it waits for approval,
  `copied` and `restored` for a doubt, `revoked`. It is settled under the lock of the row before every
  reading and again before a reading is written, so an answer that comes after the doubt is thrown
  away. A change in the cluster wakes the panel: a server that was approved, chosen or has just
  connected is read at once.
- **What holds a node.** The product tells it with `NodeHold`: `containers.servers` for the row itself,
  which only warns, and `containers.operations`, `containers.stacks` and `containers.websites`, which
  block. Nothing in `cluster` asks them yet, so a node can still be revoked with stacks on it.
- **The poll.** The job `containers.container.poll` reads every server it can reach once a minute,
  and once right after the panel has started. The start does not wait for it, and two runs never
  overlap. Up to eight servers are read at once, those that let the time run out the last time last.
  A server has 40 seconds to tell of its engine and its containers, and one that does not counts as
  silent. The next time it has 10. A refusal that comes at once does not shorten the time, and the
  time of the server of the panel is never shortened. A server that hung still gets the full 40
  seconds in every fifth poll, each server in a minute of its own turn, and in the reading after an
  operation, so one that is only slow comes back. The rest is read until 40 seconds have passed
  since the beginning, the sizes on the disk last: what is not read by then keeps its former rows,
  and the server is not silent for it. What was read is always written to the end. One server is
  never read twice at the same time: the job passes by a server that is being read, and the reading
  after an operation waits for its turn. A failure of one server does not stop the others, and the
  job fails only when no server could be polled. `containers.container.polled` is called once for
  every server that has changed, with its number in `serverId`, and the events of the lists carry
  the same `serverId`. The minute that comes while the job still runs is skipped. More than 25
  servers that hang every time take a minute or longer, and then the others are read every second
  minute or rarer; when many begin to hang at once, or the panel has just started, that poll is
  longer. The load of a processor needs two readings: until the second one a running container shows
  `…`, and a missed reading leaves the former one for the next. The poll also asks
  `containers.addresses`, for `site` and `panel_known` (section 18). When a server refuses it, the
  rest of the reading is taken all the same and the former two stay; an agent too old to tell them
  counts as one that has not told.
- **What an engine tells of itself** (kind, version, API, storage, separation of user numbers) is read
  once while its process lives. Podman looks for the packages of its programs with `dpkg-query` on
  every `/version`, `/info` and `/libpod/info`, and a poll that asked each time took a tenth of a
  processor. Every operation still sends `_ping`; the kernel names the process that listens on the
  socket (`SO_PEERCRED`), and `/proc/<pid>/stat` names its program and the time it was started. The
  answers are kept in memory under the socket, the number and that time, so a restarted or replaced
  engine is read anew, and a failed reading is not kept. When the listener is not `dockerd` or
  `podman` itself, nothing is kept: behind `docker.socket` it is systemd, which outlives the engine.
  Neither engine changes its storage or the separation of user numbers on a reload (`SIGHUP`).
  Both read the insecure registries again on it, so every pull asks the engine for them. The links on
  the way to the storage, the user numbers in `/etc` and the memory are read from the server each time.
- **What an answer is worth.** A server that was broken into writes its answers itself, so the panel
  takes them for claims. Before a table or the page of a container has them it takes the control and
  the invisible characters out, cuts long strings and lists, counts a kind it does not know for a
  violator, and keeps the first of two rows with one name. The number of the server and the time of
  the snapshot are its own. The key of a reason must stand in the dictionary of containers or among
  the `host.error.*` keys an agent gives. Its parameters are short and on one line, and none of them
  may lead the kernel to a sentence outside that list; only a bare label such as Name may be found.
  A command to run as root is told only when the panel knows it word for word. A reason that breaks
  this is told without words. So are the reasons of a snapshot past the limit on how much text of
  them is searched. Descriptions, settings files, logs and terminals are shown as they came, as the
  text of a program.
- **The way to a server.** Everything the panel asks of a server goes to the host agent of that server:
  `Reach` in `containers-core/src/reach.rs` names the node in the origin of the call
  ([13-cluster.md](13-cluster.md)), and the poll, the operations, the logs and the terminal do not
  differ from those on the server of the panel. Only a server whose recorded number of a node cannot be
  read is refused beforehand, with `containers.server.error.no_answer`. That the link is down is found
  out by the call. A reading that did not get an answer, for whatever reason of the way, says that the
  host agent does not answer. That is so on purpose for a host that is only busy as well: a poll does not
  wait for a free place, and after two polls in a row without an answer the server is `silent`. An
  operation an older agent does not know leaves the former rows of that part alone. An open log and an open
  terminal end with the link, as they do when the shell is lost.
- **No connection.** Containers keep running. The panel shows the last snapshot marked with its
  time, actions are closed, and commands are not queued for later.
- **Buttons follow the refusal.** Containers, images, volumes, networks and Compose stacks of a
  server that is not `connected` offer no action that the same rule would refuse with
  `containers.server.error.not_connected`; restarting the engine asks only that the agent answers,
  and deleting a draft asks nothing of the server.
- **A change that did not leave.** The parameter `outcome` of an error is read in one place, `fate_of` in
  `containers-core/src/reach.rs`. With `none` nothing was done, and the task sends the change again under
  the same number: 6 times 5 seconds apart while the server is not reached, and for as long as the
  operation may take while the host is busy, since that is a wait and not a refusal. Then the operation is
  `failed` with the reason of the host. `host.error.outdated`, `host.error.frozen` and a request that is
  too long end it at once. If an earlier try got further, that one decides: its refusal is told, or the
  outcome is unknown.
- **A lost answer** leaves the state "outcome unknown" with no blind retry: a change that may have left is
  neither sent under a new number nor called a failure. The panel asks `containers.op.wait` by the
  operation number and sends the change again, under the same number, only when the agent has not heard of
  it. An error of the asking itself tells nothing of the change, even one with `none`. Another server gets
  5 minutes without a connection to come back, counted from the first failure in a row, since a reboot or
  an update of its agent takes longer than 6 tries and the work goes on there. Any answer, and a host that
  is only busy or slow, begins the count anew, and the time the whole operation may take stays the upper
  limit. The server of the panel gets the 6 tries. The rule is in `Silence` in
  `containers-core/src/operation.rs`, and the change, the state of an update and the waiting of a stack for
  a container go by it. When the time is over, or the agent does not know the end either, the operation is
  `lost`, its words say that the server did not tell how it ended, and the server is read again at once.
  This holds for every operation, those on volumes, networks and images too. An update whose step has not
  changed for 16 minutes is also shown as unknown: the longest step, the health check, takes up to 15.
- **An operation whose server lost its number** is not left open. One that was still waiting is `failed`.
  One that was sent stays `sent` while the task looks for the way for half a minute, or for the next
  start of the panel, and is `lost` after that.
- **Updates and reboots** are completed by the server itself (section 11).
- A server without a private network to the panel server cannot give its apps a domain (section 18).
- A server with its own Keel installation is refused: a server has one owner. A KeelVM node is not
  connected a second time, it gets one more section of the policy.

## 17. Compose stacks

Keel reads the Compose file itself; `docker compose` is never run. What is understood becomes the
description of the stack, what is not is refused with line, column and reason, all refusals at once;
nothing is skipped silently. The file is treated as hostile input: at most 256 KiB, 32 levels of
nesting, 64 services, 10000 nodes after anchors and `<<` are expanded; a repeated key and a second
document are refused.

**Variables.** `.env` and `${VAR}` work: the values are kept with the stack, secret ones sealed, and
`env_file` becomes the same variables. The forms `$VAR`, `${VAR}`, `${VAR:-x}`, `${VAR-x}`,
`${VAR:?x}`, `${VAR?x}`, `${VAR:+x}`, `${VAR+x}` and `$$` are substituted into values only and never
change the structure of the file. An unknown variable without a default is refused. The value of a
secret appears in no refusal and no debug output.

**Understood:** `name`, `services`, `volumes`, `networks`, `configs` and `secrets` with `file:` or
`content:`, and `x-*` keys, which are skipped. In a service: `image`, `command`, `entrypoint`,
`environment`, `env_file`, `ports`, `expose`, `volumes`, `tmpfs`, `networks` with aliases,
`depends_on`, `restart`, `healthcheck`, `mem_limit`, `cpus`, `pids_limit`,
`deploy.resources.limits`, `user`, `working_dir`, `hostname`, `init`, `read_only`,
`stop_grace_period`, `labels`, `container_name`, `platform` (as a check only), `cap_add` (handed to
the rules), `cap_drop`, `security_opt: no-new-privileges:true`, `ulimits`, `shm_size`.

**Refused, each with its own reason:** `build`, `extends`, `include`, `privileged`, `devices`,
`network_mode` other than `bridge` and `none`, `pid`, `ipc`, `uts`, `cgroup`, `cgroup_parent`,
`userns_mode`, any other `security_opt`, `volumes_from`, `external_links`, `links`, `profiles`, any
other `deploy`, `scale` and `deploy.replicas` above 1, a volume `driver` other than `local` and any
`driver_opts`, `external: true` (except in a stack being taken under management), `runtime`,
`sysctls`, `gpus`, and `logging`, because Keel manages the logs. An unknown key is refused with the
nearest known name.

**Passwords in the text.** The file is kept as it was typed and is readable by whoever may read
stacks. A secret with its `content:` in the text is refused and the file is not saved: its place is
a file marked as secret or a secret variable. Two cases are not recognised and stay open in the
database: a password in a file that cannot be read as YAML, which is still saved as a draft, and
a password typed beside a `${VAR}` in the same value.

**Volumes and files.** A named volume is a volume. `./folder:/path` is a folder of the stack of the
first level. An absolute path is a folder of the server, which the policy must allow. A line such as
`./nginx.conf:/etc/nginx/nginx.conf:ro` is a settings file: the screen asks to paste its content,
Keel stores it with the stack and mounts it read-only. A change of it recreates the containers that
use it.

Services start in the order of `depends_on`; a cycle is refused. Volumes are named
`<stack>_<volume>` and containers `<stack>-<service>`, and `container_name` wins. Before a change is
applied the screen shows what is recreated and why, what stays, and which volumes and networks
appear or are no longer needed. Volumes are never removed by themselves.

**Applying.** A stack is applied by one operation of `containers` with one task. The module of the
stacks turns the saved text into a list of steps, and the runner that already carries out single
operations goes through them: every step has a number written down beforehand, the outcome of a step
is written down before the next one begins, and after a restart of the panel the finished steps are
skipped. The values of variables and the contents of files wait sealed beside the operation and are
erased when it ends or when it has not moved for an hour. The arguments, the task, the events and
the audit log hold names only.

The steps go in this order: all images; missing volumes, networks and folders of the stack; services
that are gone from the file but hold a port or a name that is needed; the services in the order of
`depends_on`, each after the conditions it names; a look at everything that was started; the other
services that are gone. So nothing stops until every image is there. Settings files travel inside
`create` and `recreate` and belong to the container: the agent knows a stack only once it has a
container. One service with its variables and files therefore has to fit into 900 KiB. A folder of
the stack belongs to the number in `user`, or to 0.

**What was shown is what is applied.** `containers.stack.plan` answers the changes and a mark made of
them, of the revision of the stack and of the containers it has. `containers.stack.apply` counts the
mark again under the lock of the server and refuses when it differs. A save during an apply is
allowed and does not reach it. An apply without work, after a change of a comment or of
`depends_on`, ends at once and writes the new text down as applied. `unrecorded` in the answer tells
that there is something to apply although no container changes: the text, the values, the files or the
services differ from the applied ones, a failed apply left another number of expected services, or a
volume or a network is missing. Without steps and without it an apply is refused.

**Domains.** Checking, saving, planning and applying ask the module of publications about every service
that would be made or made again and about every container whose name the file no longer has, by the
rules of section 18. What it refuses joins `blocked` with the domain in it. Such a file can be saved, but
it has no plan and is not applied: when it asks for a port another domain leads to or has just left, and
when a published port of the stack itself would disappear with its service, with another
`container_name` or with another port inside. A service that takes the container name of another one
does not take its domain: the former container counts as going away, whatever ports the new one has.
The website is not withdrawn by itself, since a slip in the file would cost its certificate. A published port that only gets another number on the server is applied,
and `websites` in the answer lists it: `service`, `domain`, `from` and `to`, the numbers of the port
before and after. When the website would lead to another address too, the row has `fromAddress` and
`toAddress`, both as address and port, and the screen shows those. The website moves after the
end of the operation; if the apply fails and the former container is back, it has not moved. The rows are
part of the mark, so if a port that the apply moves or drops is published or unpublished after the look,
the mark is another one or there is no plan any more, and the apply is refused. A caller who may not read
`containers.publication.list` gets no rows, neither in the answer nor in the mark, but the refusals name
the domain to whoever may read the stack. An error while the publications are read is an error of the
call and never a permission.

**Ports open to the world.** A port of a service may name one exact address of the server, and then it
is open to the world. Without an address, or on a loopback one, it stays closed to others. `0.0.0.0`,
`::`, link-local and multicast addresses and an IPv4 address written inside IPv6 are refused with the
line, as section 9 does it for a single container.

`opens` in the answers of `.check`, `.save` and `.plan` lists what an apply would open: `service`,
`container`, `address`, `port` (on the server), `target` (inside) and `protocol`, in the order of the
file. A port is in the list when its service would be made or made again, unless the running container
of that service has the same port open now, by all four of its parts, as the last reading of the server
found it. So another image does not ask again about a port that is open, while another number inside
does. The container is looked at and not the applied text, because after an apply that failed half way
the text still names a port the container no longer opens, and going back to that text would open it
without a question. A stopped container opens nothing, so its ports are asked about again when it is
made again. Starting it as it is needs no new consent: its ports were agreed to when it was made. Whether a
website of another container leads to one of them is asked all the same (section 18).

Applying with a list that is not empty needs `open: true`; without it the apply is refused with
`containers.stack.error.opens`, which names the addresses, and nothing begins. The list is part of the
mark, so the consent is to the plan that was shown and to no other. The answer of `.apply` repeats the
list, and with it the audit log keeps the service, the address and the port in the one event of the
apply.

Checking, saving and planning ask the agent for the addresses of the server when a service that would
be made has an open port, and not otherwise. An address the server does not have joins `blocked`
(`containers.stack.error.address` with the ones it has, or `.no_address`), and so does the refusal of an
agent that does not answer: the text is saved, but it has no plan. `.apply` holds locks and does not
ask; the last word belongs to the agent, which refuses `create` and `recreate` on an address that has
gone meanwhile.

**What counts as applied.** With the applied text Keel keeps, sealed, a mark of every service, made
of its whole description with its values and files, and the engine number of the container made from
it. A service stays when both agree. It is recreated when the mark differs, when the container was
replaced on its own page, or when the last apply did not reach it. The same value that has become
secret is a change.

**A failure half way** stops the list. The agent brings back the one container it was recreating;
the services before it keep their new version, the ones after it are not touched, a new container
that does not get up stays to be looked at, and volumes and networks made on the way stay. The
applied text remains the former one, only the marks of the finished services are new, so the next
look shows exactly what is left and another apply finishes it. A whole stack is not rolled back: the
data behind it could not be. When no container was touched, only the reason is kept.

**Start, stop, restart, remove** are the same kind of operation over the containers the stack has.
Stop and remove go backwards. Removing a stack takes away its containers, its own networks and what
Keel keeps about it; volumes and folders stay on the server, and so does a network with a `name` of
its own, which another stack may share. A stack with services published on domains is removed only
together with their websites. They are withdrawn at once, and the first step waits until all of them
are gone and the ports have rested, as section 18 says.

**Refused for now, in words and with the line:** a folder of the server by its absolute path, a port
without a number on the server, a port below 1024 or another closed one, a user that is not a number,
and a secret in `command`, `entrypoint`, `labels` or `healthcheck`, which the agent keeps in the open.
A stack whose name already runs on the server without Keel is not applied. Taking it under management
comes later.
The rules of a description that are the same on every server are checked with the text: the numbers
of variables and files, the ranges of the limits, the capabilities, the labels of the engine. What
only the policy of a server decides, its open labels, the extra capabilities and the ceiling of
memory, is checked by its agent, so such a refusal comes during the apply.

A port that moves between two services of one stack is refused before the apply when the service that
holds it lets it go later than the other one needs it, or keeps it: `depends_on` sets the order, and
Keel does not stop a service ahead of its turn. Two services of one stack cannot publish one number of
one protocol, even on different addresses. One service may publish it on several addresses.

Two sources never share one name of a mounted file, whatever they hold: an answer that depended on
the content would tell a guess at a secret file from a miss. A secret `env_file` shows in the changes
as one reason under its own name, without the names of its variables.

**Known limits.** Networks made by a later apply that failed may stay on the server when the stack is
removed, because only the networks of the applied text are taken away. The length of a secret can be
measured by an administrator of stacks through the refusal of a value that is too long. A `$word` in
a value of a secret `env_file` is looked up among the variables of the request, so a refusal that
goes away confirms a guess at the word. A check or a save that attaches a kept secret file as an
`env_file` for the first time, compared with the saved text, therefore names the file in the audit
log.

**A stack that already runs.** Later: it is taken under management: paste the file, read the
differences in image, ports, volumes and variables (names, not secret values), confirm. The project name and the
volumes are kept, and nothing is recreated before the confirmation. The previous containers are kept
until the new ones pass their check and come back by themselves otherwise. A folder such as
`/opt/app/data` is first named by root in `agent.yaml`; until then the stack counts as a violator,
with logs, start and stop but no terminal.

## 18. Publishing on a domain

A container is opened in one of three ways: on a domain, only to the server, or on a port.

On a domain, a bridge of `containers` to KeelPanel makes a site of a second kind in `hosting-web`:
nginx takes the domain with a certificate and passes requests to the address of the app. Only the
bridge sets that address; a customer cannot, or a site would reach internal services. The DNS record
and the certificate are optional, as for any site.

- `hosting_site` gains `target` (`http://<address>:<port>`) and `origin`
  (`containers:<publication id>`). A site with a `target` forwards and has no PHP version.
- The address is an IP only: 127.0.0.1 or `10/8`, `172.16/12`, `192.168/16`, `100.64/10`,
  `fc00::/7`; the port is 1024–65535 except 1500–1502, 2375, 2376, 3306, 5432 and the port of the
  panel. Host names and `https` are not accepted. The module checks it when it writes and the agent
  checks it again when it applies the template, so a compromised panel gets through the template no
  more than it already can.
- `hosting.site.publish`, `hosting.site.retarget` and `hosting.site.unpublish` are called only by
  another module, not by a person or a token. A repeat with the same `origin` and data answers the
  earlier site.
- `X-Real-IP` and `X-Forwarded-For` are replaced with the real address, not appended to what the
  client sent. The site's own nginx lines still cannot hold `proxy_pass`. A restore
  leaves the address the site has now: the port of an older one may serve another app.
- A person may delete such a site; the app stays without a domain.

For an app on another server the path is visitor, nginx of the panel with the certificate, private
network, port of the container. The port is closed to everyone but the panel server, whose address
is written on that server with `keel containers address` (section 15) and not in an operation. This
leg is not encrypted, so only a private network or WireGuard is used; a public address is refused.

### The address of a server

The website of a container leads to a port at an address of the server the container runs on. The
server names its address for websites itself, and a server that was broken into can name any, the panel
server or a neighbour of it, so the panel keeps two apart in `containers_server`: `site_told`, what the
server said at the last reading, and `site_address`, what a person confirmed. One question,
`Server::website_at`, answers for the address of a port whether a website may lead there, and `target`
is built from the address of that port.

- On the server of the panel a port at `127.0.0.1` always fits, whatever address the agent tells: nginx
  is on the same machine, and the form of a container and Close put a port there. A port at `site_told`
  fits too, once `panel_addresses` of the policy names the panel. The agent there is as trusted as the
  panel, so nobody confirms the address.
- On another server only a port at `site_address` fits, only while `site_told` is the same and
  `panel_addresses` of its policy names the panel, and only when the address is private (`10/8`,
  `172.16/12`, `192.168/16`, `100.64/10`, `fc00::/7`). A loopback address of another server never fits:
  on the panel server it is the panel server itself.

If a container opens one port inside at both addresses of the panel server, a website is led to the one
at `127.0.0.1`, and of several at one address to the lowest. A port KeelPanel does not admit, such as
3306, is passed over for the next one that fits; when it admits none, the refusal is about the first. An
ordinary installation tells no other address, so there nothing else ever fits.

A port that does not fit is refused with the reason. For another server these come first, whatever the
port: nobody confirmed the address (`address_unconfirmed`, a loopback and a public one included), the
server names another one now (`address_changed`), or its policy does not name the panel
(`panel_unknown`), so its ports are closed to it. On the server of the panel only `panel_unknown` is
met, and only for a port at `site_told`. A port at any other address is `port_address`.

What happens when the address changes depends on the server.

- Another server names another address or none: what is published stays as it is, `target` does not
  change and the website goes on leading where it led. A new publication, a move to another port and a
  change that would put the published port elsewhere are refused with `address_changed`, and nothing
  follows until the address is confirmed again. Confirming it is a deed of its own and is not in the
  panel yet.
- The server of the panel names another address: a website stays while its container still has the port
  it leads to, and follows the container by itself once that one is made again at the new address.
  `address_changed` is never answered there.

On either server the port stays taken while a website leads to it, at a former address too: the question
who holds a port asks for the server and the number and not for the address when the port is to stand
where a website may lead, at `127.0.0.1`, `site_told` or `site_address`. A TCP port at any other address,
a former one or a public one, is taken only while a website of another container leads to that very
address and number: a stopped container does not hold its port. Two containers therefore share a number at
two addresses. A number held after a website moved (below) counts only where a website may lead, since it
is kept without its address. `Publications::may_take` tells the two cases apart for everyone who asks. A
UDP port is never taken, as no website leads to one.

A port described without an address stands on `site_told`, or on `127.0.0.1` while nothing is told,
because the agent puts it there, and the panel compares, shows and names it at that address. Such a port
is not open to the world. A public address told by another server is not believed, since an agent allows
none in its policy, and a port there counts as open to the world.

### Publications

A publication ties one TCP port inside a container to one website. It is a row of
`containers_publication`, and the `origin` of its website is `containers:<id of the publication>`, so
no other publication and no other module can move or withdraw that website. The row and the website
are written in one transaction, and an error of KeelPanel undoes both. A website is never written
without its row or the other way round, so an error of a nested call is always passed on, at most
with its field renamed to the one of the form (`target` is `port`).

- Only a container Keel made itself is published, in a stack or not, and only a port at an address
  a website may lead to (above). A port elsewhere is refused with the address it should be at
  (`port_address`), `127.0.0.1` on the server of the panel. Ports the server needs itself are refused
  by KeelPanel, which `hosting.site.admitted` answers beforehand.
- A container that does not run is not published on a port another container of the server has at that
  address or at every one (`containers.refusal.port_taken`): the domain would lead to that one. The other
  one is of any kind and runs by the last reading, or an operation under way, or newer than that reading,
  is to bring it up: then its ports of the last reading count and those written in the order. If the port
  inside comes out at several addresses, the website is led to the first that is admitted and free. A known
  limit: the order of `containers.container.revert` does not name the ports of the previous version.
- While an operation on the container is under way, one on its stack included, `create` and `edit` are
  refused with `containers.failed.in_progress`: an apply has already checked its ports, and a new
  publication would pass that check by. An operation of either kind that did not succeed
  counts too until the server is read again. The list offers neither Publish nor Edit meanwhile; the
  notes and Unpublish stay as they are.
- The key is the server, the name of the container and the port inside, so an update, which makes the
  container again under the same name, keeps the publication. If the container was changed outside
  Keel, or the name now belongs to a container Keel did not make, or the port is gone or its address
  cannot be published, the row is `waiting`: the domain goes on leading to the same port of the
  server, whoever listens there once the 10 minutes of section 9 are over, and the note says so. A container of another kind is offered nothing but Unpublish.
- If the port inside only got another port of the server, the website follows it. The internal
  function `containers.publication.follow` locks the server, the publication and the website, compares
  the port in the last reading of the server with `target` and calls `Websites::retarget` only when
  they differ, so a repeat does nothing and of two checks at once one moves the website. The row and the
  website change in one transaction. It moves only to what may be published anew: a running, unchanged
  container of Keel, a port at an address a website may lead to, which `hosting.site.admitted` allows. A
  stopped container does not hold its port, so another may listen there. While an operation on the
  container is under way, or one that failed is newer than the last reading, nothing moves. While
  `target` is still one of the addresses of the port inside, nothing moves either. The new port must be
  free by the same question a new container asks (below), so a website never goes to a port that a
  website of another container leads to or has just left.
- The note of such a row depends on the state of things and not on the rights of the reader: the domain
  follows by itself while the container runs, or once KeelPanel and its component Web server are on.
  The advice to unpublish is given only when the domain cannot lead to the new address.
- The check runs after a poll that found a change in containers, after the end of an operation, and
  every 5 minutes as the job `containers.publication.catch_up` for whatever was missed. It first asks
  `containers.publication.behind`, which writes at most a missing `gone_at`, what is to move, and calls
  `.follow` for these only, each in a transaction of its own: one that fails is told in the log and does
  not hinder the others. The check goes through every server, that of the panel first, and on one whose
  address may not be led to nothing moves. A server that cannot be looked at is told in the log by its
  name and does not keep the next one back. There is one pass at a time: servers read together ask for it
  together, those that ask while it goes share the one after it, and a website that has moved is not
  called again, so one move leaves one record in the audit. While KeelPanel or the component Web server is
  off the answer is empty, and the job catches up once they are on. If KeelPanel has no such website any more,
  the publication becomes `leaving` with `gone_at`, as after Unpublish.
- The former port of the server is held in `containers_publication_port`, since nginx finishes requests
  with the former settings: after following, after `containers.publication.edit`, when a live publication
  is published again after its container got another port, and when a `leaving` one that has not rested
  yet is published anew on another port. It is held for 10 minutes, and no less than about 5 after the
  website works on the new address: every run of the job gives another 10 minutes while the website is
  not `active` or still leads to that port of the server, at whatever address, and while KeelPanel is
  off. If the website is gone, the time runs as usual. The job deletes what expired.
- The creation of a container locks the server first and asks the trait `Publications` about the port.
  It is refused on `serverPort`, with the domain, while a live publication of another container leads to
  that port, a `leaving` one has not rested its 60 seconds, or the port is held for another container.
  With KeelPanel off a website that is not known to be gone keeps the port, and the answer says to turn
  KeelPanel on. The container itself gets its own port back at once. A stack asks the same for every TCP
  port of every service it is to make, under the same lock, and at an address where no website may lead only a
  website that leads to that very address counts (above).
- A container that does not run holds no port, so whatever starts it asks `may_take` for every TCP port it
  is to have, under the lock of the server: `containers.container.start`, `.update`,
  `containers.container.port.*`, `containers.container.file.*`, `containers.stack.start`, and an apply for a
  service it starts as it is. The refusal names the domain and the port. A container that runs, by the last
  reading of the server, has its ports already and is not asked about: `containers.container.restart` and
  `containers.stack.restart` begin only for one that runs. One in the state `restarting` does not hold its
  port, though it is about to: its neighbours are refused that port, and it counts as one that does not run
  when it is started again, changed, published or followed; `containers.stack.restart` asks for such a service
  too. Stopping never asks. Nobody is asked when a container comes up without the panel: the agent starts a
  fallen one again and those with `want: running` after a boot or a restart of the engine, and a person may
  start one past Keel. That is a known limit.
- Making a container again moves a port without an address to the address the server tells now, and a
  website of another container may lead there. So `containers.container.update`,
  `containers.container.port.*` and `containers.container.file.*` ask about a container that runs too, but
  only for the ports it does not have yet at that address and number. The ports come from the record of the
  agent. `.update` reads it before its transaction, and only when a port of the last reading stands elsewhere
  than at the address the server tells; it is refused when the agent does not answer. When a port does move,
  `.update` and `.file.*` ask `may_change` first (below), so a container does not leave while its own website
  cannot follow. A known limit: the panel knows the address of the server from the last reading, so when it
  changes after that, or while the operation waits in the queue, the port moves and nobody is asked.
- Whoever is to change the ports of a container asks `Publications::may_change` first, with all the ports
  the container will have, or with none if it goes away or its name passes to another service of the
  stack. A port without an address is one at the address the server tells.
  The answer is a refusal or the list of the websites that will follow. A live publication refuses when
  its port inside is gone or stands where no website may lead (`port_published`), when the port moves and
  the address of the server may not be led to (`address_unconfirmed`, `address_changed`,
  `panel_unknown`), when the number on the
  server changes while KeelPanel or its component Web server is off (`follow_off`), and when a website may
  not lead to the new number (`follow_closed`). A `leaving` one refuses until it has rested, unless the
  container keeps the port of the server the website leads to (`port_leaving`, or `still_leaving_off`
  while KeelPanel is off and the website is not known to be gone). Like the creation of a container, the
  question may write a missing `gone_at` on a connection of its own, so whoever asks inside a transaction
  holds the row of the server and no row of a publication. `containers.container.port.list` asks without
  a transaction and holds nothing: its answer only draws the buttons, and the change asks again under the
  lock.
- `containers.container.revert` brings the previous version back with the ports it had, so once the
  ports it opens are confirmed (section 9) it asks the same as an apply: `may_change` with all those
  ports, then `may_take` for every TCP port, under the lock of the server. The
  ports come from the agent (`containers.get`), which is asked before the transaction; what a caller
  sends in their place is overwritten. When the agent does not answer, its refusal is passed on and no operation is
  put. When it knows no previous version, or the container is not the one it told of, the answer is
  `containers.container.error.ports_changed`; the operation compares the container once more before the
  server is told to change it. The containers are read before the operation is closed and again after
  it: between its end and the reading nobody can publish a port that is gone.
- The functions `containers.container.port.*` ask the same way: `may_change` with the whole new list and
  `may_take` for a TCP port that is new, or for every one when the container does not run. A published
  port is therefore neither removed, nor opened to the internet, nor given another port inside
  (`port_published`); unpublish it first. It may
  get another port of the server, and the website follows it after the operation. When the new container
  does not come up, the website stays where it was.
- The functions `containers.container.file.*` ask nothing of a container that runs: the ports stay as they
  are, and the website is not moved. It does not answer while the container is made again.
- A repeat with the same container, port, domain and user answers the publication there is, unless it would
  be refused now, as while the container is down and another one has its port. Another domain on the same
  port is refused on `port`.
- Deleting a container, whoever made or changed it, while its name on that server is published is
  refused with the domains (`containers.publication.error.unpublish_first`) unless the call has
  `unpublish: true`. With it every website of the container is withdrawn in the transaction of that
  call and with the rights of the caller: all of them or none, and a refusal of the deletion itself
  undoes the withdrawal too. A `within` hook of `containers.container.remove` does this; the module of
  containers knows the trait `Publications` and nothing of websites. The confirmation is filled by
  `containers.container.remove.preview`: it names the domains, says what goes with them and adds the
  parameter by itself. A caller who may not read `containers.publication.list`, for want of the mask or
  of the right, gets the preview of a container that is not published.
- The hook and the creation of a publication both lock the row of the server first, so neither passes
  the other. The order of locks is server, publication, website, zone; the hook takes all publications
  of the container at once, in the order of their ids. The deletion of a website in KeelPanel keeps to
  it: a `within` hook runs before the handler, so it takes the publication before the handler takes the
  website. The hook of a deletion never asks for missing websites as the task below does: that writes on
  a connection of its own, to rows the hook has locked.
- The deletion begins at once and its operation stays `waiting` until every website is gone and 60
  seconds have passed since ([07-ecosystem.md](07-ecosystem.md)). Only then is the server asked to
  delete the container. Until that moment the container is left as it is and keeps its port, so the
  domain never leads to a port another program could take; the rule of section 9 for a port just left
  stays the second line. The task looks every second. A restart of Keel does not end the wait, it begins
  anew. A cancel ends it: the container stays, the domains do not come back. While it waits, no other
  operation on the container begins and nothing is published on it.
- The operation keeps which container was asked to be deleted and compares it with the one there is
  before the server is asked. If another one, made outside Keel, has the name by then, the operation
  fails with `containers.container.error.recreated` and nothing is deleted. A container the engine no
  longer has is recognised by the number of its record.
- After 10 minutes of waiting the operation fails with the last reason, as a rule
  `containers.publication.error.still_leaving`, and the container stays as it was. KeelPanel goes on
  deleting the website by itself, and another deletion of the container waits again, without `unpublish`
  since nothing is published any more. An error while the rows are read is not a permission: it counts
  as "not yet".
- Removing a stack follows the same rules for all containers of the stack at once: refused with all
  their domains and the name of the stack, or, with `unpublish: true`, every website is withdrawn in
  the transaction of that call or none is. `containers.stack.remove` does it in its own handler, by
  `withdraw_all` of the module of publications, after it has checked what there is to remove and
  before it puts the operation. The order of locks is server, stack, publications by their ids,
  website, zone. The names of the containers are kept in the plan of the operation, and it stays
  `waiting` until the ports of all of them are free. Before that no step is begun, so after a cancel
  or 10 minutes of waiting the stack is whole, only without its domains.
- Unpublishing does not delete the row. It becomes `leaving`, and `gone_at` is written when KeelPanel
  deletes the row of the website, which it does after nginx has let the port go. A website that is
  already missing when it is unpublished gives `gone_at` at once. If a `leaving` row has no `gone_at`,
  the waiting task and the job `containers.publication.catch_up` ask KeelPanel for the website by
  `hosting.site.get`, and when there is none write `gone_at`.
- A `leaving` row is deleted 60 seconds after `gone_at` by the task that waits for it or by the job,
  whether its container is still there or not. The statement checks the state and the time itself, so
  a row published again meanwhile stays.
- A container whose deletion is done and whose row the server was not read for again counts as being
  deleted, so nothing is published on it.
- A `leaving` row is not a publication: the list shows its port as an ordinary one, and the port can be
  published again, on the same row, once the website is gone. Until then `create` and `edit` answer
  `containers.publication.error.port_leaving` on `port`.
- The section DNS of the form adds the record of the domain to a zone KeelDNS has on this server.
  The administrator types the IPv4 or the IPv6 address, at least one of them; Keel does not guess
  it, since the server may stand behind NAT. The rules are those of `hosting.site.publish`
  ([07-ecosystem.md](07-ecosystem.md)): the longest zone of the account of the hosting user, no
  overwriting, no record under a name delegated by an NS record, one refusal for no zone and for a
  zone of another account the caller may not see, and nothing published when the record is refused. The aliases get no
  record, and unpublishing leaves the record. The section is shown when `dnsOffered` of `.defaults`
  says so: KeelDNS is enabled on this server and its component is on, and the caller may add
  records. With DNS on another server there is no section.
- A website deleted by a person goes the same way. The removal of the account touches its rows only
  after the account itself is deleted, when no module holds a website of it: they become `leaving` with
  `gone_at`. A removal that fails leaves them as they were.

The modules are three. `containers_publication` is always loaded and owns the table, the functions
and the words. The bridge to `panel` loads `containers_publication_local` beside it when KeelPanel is
enabled and `containers_publication_off` when it is not. With KeelPanel off the rows are listed with
their domains and without links or actions, nothing can be published, and the deletion of a container
that is published, or whose website is not known to be gone, is refused at once, with `unpublish` too
(`unpublish_first_off`, `still_leaving_off`): KeelPanel has to be turned on first.

The websites are reached inside the call, where neither the switch of the component nor the scope of
a token is looked at for ordinary functions, so the local side does it itself before anything is
written:

- A token needs a mask for the function of KeelPanel too: `hosting.site.publish`, `.retarget` or
  `.unpublish`. With `containers.*` alone the answer is `keel.error.token_scope`. The record needs a
  mask for `dns.record.create` besides. Deleting a published container with `unpublish` needs the masks
  `containers.publication.delete` and `hosting.site.unpublish` besides its own, and so does removing a
  published stack.
- While the component Web server is off, publishing and moving are refused with
  `keel.error.component_off`, and so is publishing with a record while the component of KeelDNS is
  off. Unpublishing is allowed: the website goes to `removing`, and KeelPanel repeats the deletion of
  its files until it succeeds. Deleting a published container is refused then with
  `containers.publication.error.unpublish_first_web_off`, also with `unpublish`: the port is unpublished
  on its own first. A server where nginx is not installed is not told apart: the website is made and its
  row says that it does not work.

## 19. Modules, tables, functions, permissions

| Crate | Module | Functions | `requires` |
|-------|--------|-----------|------------|
| `containers-servers` | `containers_server` | `containers.server.*` | — |
| `containers-core` | `containers` | `containers.container.*`, `containers.image.*`, `containers.volume.*`, `containers.network.*`, `containers.registry.*` | `containers_server` |
| `containers-stacks` | `containers_stack` | `containers.stack.*` | `containers_server`, `containers`, `containers_publication` |
| `containers-publish` | `containers_publication` | `containers.publication.*` | `containers_server`, `containers`, `cron` |
| `containers-apps` | `containers_app` | `containers.app.*` | `containers_server`, `containers`, `containers_publication`, `containers_stack`, `cron`, `host`, `task` |
| `containers-publish-local` | `containers_publication_local` | none: the websites through KeelPanel of this installation | `containers_publication`, `hosting`, `hosting_certificate`, `hosting_site` |
| `containers-publish-off` | `containers_publication_off` | none: the same trait while KeelPanel is off | `containers_publication` |

The crates `containers-engine` (the client), `containers-rules` (pure functions: formats, policy,
description, request body, kinds, taint, the table of section 5, port rules) and
`containers-compose` (the reader of section 17) are libraries without modules. The last two modules
are the sides of the bridge to KeelPanel (section 18) and are not in the list of modules of the
product; `containers_account` comes with the second release.

Every action runs as a task of one internal function, `containers.container.operation.run`, so the
task carries a title of its own ([05-modules.md](05-modules.md)): "Restart nginx" instead of "Action
with containers". The key is `containers.task.` and the name of the function without `containers.`,
and the only parameter is `name`, the name of what is acted on. A name comes from outside, so it is
never a part of the key. The functions that have words are listed in `TITLED` of
`containers-core/src/operation.rs`; an action missing there fails a debug build at its first start.
Tasks made before the titles keep the common name.

`containers.container.create` is one task: it downloads the image, makes the missing volumes, the
network if there is none yet, then the container. The values of variables and secrets and the content of
the settings files wait for it in `containers_operation.values_sealed`, sealed, and are erased when the
operation ends, however it ends, or an hour after it last moved. Together they are at most 768 KiB of
JSON (`containers.container.file.error.total` on `files`), because the line of a request to the agent is
at most 1 MiB; more files are added after the container is made. The login of a registry is put into `image.pull` only when
it is sent to the agent, after the same check as `containers.registry.check`. If the panel cannot
reach the registry, the image is asked for without the login. The right
`containers.container.manage` is enough for all of it, the kept login, the new volumes and the new
network included.

`containers.image.pull`, `containers.volume.create`, `containers.network.create` and
`containers.container.create` take `server`, the number of a server. Without it, or with an empty one,
it is the server of the panel; an unknown one is refused on `server`
(`containers.container.error.server`). The lock, the names that are taken, the volumes, the network and
the class of the task are those of the chosen server, and a network of another server is refused on
`network`. For a server whose number of a node cannot be read the answer is
`containers.server.error.no_answer`, and for one the last poll did not find `connected` it is
`containers.server.error.not_connected`; neither an operation nor a task is made then.
`containers.network.options` takes the server in `scope.server` by the same rule and offers nothing for an
unknown one. The forms of an image, a volume
and a network are read with `containers.server.defaults`, which needs no permission beside the level, so
it closes a form to nobody. It answers `severalServers`, whether there are several and the caller may
read them, and then `server`, the one of the panel; the field is shown only while it has a value.

The screen of a new container is a view of its own and asks `containers.server.defaults` by itself,
without waiting for the answer to show the form. With several servers its first field is the server,
with the one of the panel chosen; without them, and after any refusal or failure of that call, there is
no field and `server` is not sent. Another choice reads the networks again with it in `scope.server`
and drops the chosen network, and suggests only the volumes of that server, narrowed by `serverId`.
For another server the hint of the port says that it opens at the address of that server for websites
to the panel alone, and to that server alone while it has no such address.

`containers.container.remove` takes `unpublish`, which has to be `true` when the container is published
(section 18). `containers.container.remove.preview` is what its confirmation is filled with: the usual
words and, for a published container, a warning with the domains and the option `unpublish`, which the
confirmation always sends. A caller of the API sends it by itself. `containers.container.revert` takes
`open` in the same way, and `containers.container.revert.preview` fills its confirmation (section 9).

The ports of a container are `containers.container.port.list`, `.get` (what the forms open with),
`.add`, `.edit`, `.open`, `.close`, `.remove` and the choices `.addresses`. Reading the list needs
`containers.container.read`, everything else `containers.container.manage`. The list takes the
container in `scope.container`. Its rows have one key made of the container and the place of the port,
`<container>/<address>:<port of the server>/<protocol>`, such as `…/127.0.0.1:8080/tcp` or
`…/[2001:db8::1]:8080/tcp`, because a form sends nothing but its key and the fields it shows. The server
takes the container from before the first `/` and compares the rest, as text, with the ports the agent
tells of; a key that names no port of the container is answered with `ports_changed`. The rights, the
lock and the operation are those of the container.

| Function | Parameters |
|----------|------------|
| `.add` | `id` (of the container), `port` (inside), `serverPort` (1024–65535; the same rule as at the creation when it is not given) |
| `.edit` | `id` (of the row), `port`, `serverPort`; the address stays |
| `.open` | `id` (of the row), `address` (one of `.addresses`, which take the row in `scope.id`) |
| `.close`, `.remove` | `id` (of the row) |

| Member of a row | Meaning |
|-----------------|---------|
| `id`, `container` | the key above and the container |
| `address`, `serverPort`, `port` | where the port comes out on the server, and the port inside such as `80/tcp` |
| `canChange`, `canRemove`, `canOpen`, `canClose` | what may be done with the port now: nothing while an operation on the container is under way |

For a container Keel did not make the list shows the ports of the last reading and allows nothing. For
one of its own it asks the agent, and answers the refusal of the agent when it is silent. A change is
refused with `containers.container.port.error.in_stack` for a service of a stack, `.address` on
`address`, `.repeated` when the container already has that port at that address, `.same` when an edit
changes nothing, and
`containers.failed.in_progress` while another operation on the container is under way.
`containers.container.get` answers `canChangePorts`: whether the container has these functions at all.

The settings files of a container are `containers.container.file.list`, `.get` (what the form opens
with), `.add`, `.edit` and `.remove`. Reading the list needs `containers.container.read`: it tells the
path, the name, the size and whether the file is secret, and never the content. Everything else, `.get`
included, needs `containers.container.manage`. The list takes the container in `scope.container`. The
key of a row is `<container>/<first 12 digits of its engine id>/<name>`; a key of another version, or of
a file the container does not have, is answered with `ports_changed`.

| Function | Parameters |
|----------|------------|
| `.add` | `id` (of the container), `name`, `target`, `secret`, `content` |
| `.edit` | `id` (of the row), `target`, `content`; the name and `secret` stay |
| `.get`, `.remove` | `id` (of the row) |

| Member of a row | Meaning |
|-----------------|---------|
| `id`, `container` | the key above and the container |
| `name`, `target` | the name that tells the files apart, and the path in the container |
| `size`, `secret` | the size in bytes, and whether the content is never shown |
| `canChange` | whether the file may be changed and removed now |

`.get` answers `id`, `name`, `target`, `secret`, `content` (empty for a secret file) and `contentHelp`,
the words below the field. A change is refused with `containers.container.file.error.in_stack` for a
service of a stack, `.name` and `.repeated` on `name`, `.many` on `name` for the 65th file, `.large` on
`content` above 256 KiB, `.not_text` on `content` when so many of its characters are control characters
that it is above 768 KiB in JSON, `.same` on `content` when an edit changes nothing, and
`containers.refusal.target_twice` on `target` when a volume, a folder or another file has the path.
`containers.container.get` answers `canChangeFiles` under the conditions of `canChangePorts`.
`containers.container.create` takes `files`, a list of `name`, `target`, `secret` and `content`.

The terminal of a container is `containers.container.terminal`, a byte stream (`r.pipe`,
[05-modules.md](05-modules.md)) of level `admin` with a permission of its own. It takes the row of
the container as `id`, `shell` (`auto`, `sh`, `bash` or `ash`) and the window, `columns` and `rows`
from 1 to 500. `auto` asks for bash and, when the agent answers `containers.failed.no_shell`, for
sh. The frames to the panel are those of `keel_sdk::terminal`; what the shell says goes to the
screen as it is.

`containers.container.get` answers `terminal`, `{ allowed, reason }`, where `reason` is the key of a
sentence without parameters and is null when it is allowed. The whole `terminal` is null when the
viewer has no permission or a token that may not open one. It is allowed where the gate of section 5 would let it through as far as the row knows: the
server is that of the panel and answers, the container runs, and it is an own one or a foreign one
Keel has no record of, with user numbers of its own or on a server that accepts shared ones. The
opening looks at the same things and refuses with the same key before the agent is asked. The agent
decides: a tainted volume, folder or network, an operation under way and an image without a shell
are left to it, and its refusal comes in its own words.

One task (`keel_sdk::terminal::relay`) stands between the screen and the stream the agent hands over
(`containers.terminal`, a stream of [06-host.md](06-host.md)). To the agent go the same frames as
from the screen; the agent answers `0`, a length of two bytes and the output, and as its last frame
`1`, the reason and the exit code of four bytes. Each direction keeps 64 KiB and one frame at most,
so a screen that does not read stops the shell. A closed page drops the stream of the agent, and the
agent closes the shell.

A terminal ends when the shell does, when the container stops, when the agent loses the engine or
the panel the agent, after 30 minutes without input (a new size of the window is not input), and
when the container has changed: every 10 seconds, and right after the opening, the row is read
again, and the terminal is closed when the row is gone, has another engine id or no longer allows a
terminal, and also when it cannot be read. The last line on the screen is the reason in the language
of the person. A lost connection does not always stop what was started inside: a program that left
the terminal (`nohup`, `setsid`) goes on, and Keel does not look for it.

The audit gets one record of the opening, with the id of the row, the shell asked for and the
window, and as its result the name of the container, its server and the shell that has opened, and
one of the end, `keel.pipe.close` with the numbers of bytes. Input and output are written nowhere;
the log of the panel gets the name of the container and the reason of the end.

The functions of `containers_stack` are `containers.stack.list`, `.get`, `.check`, `.save`,
`.delete` (a draft that was never applied), `.plan`, `.apply`, `.start`, `.stop`, `.restart`,
`.remove` and `.remove.preview`. `.check` changes nothing, but a new value for a secret of a saved
stack goes to the audit log by its name: otherwise a secret could be guessed without a trace.
`.check`, `.save` and `.plan` answer `opens`, the ports the apply would open to the world. `.apply`
takes `open`, the consent to that list, and answers the operation together with `opens` (section 17).
`.remove` takes `unpublish` as the deletion of a container does, and `.remove.preview` answers a
warning with the domains of all services and that option, or nothing when none is published.

The functions of `containers_publication` are `containers.publication.list`, `.create`, `.edit` (the
port inside), `.get`, `.delete` (Unpublish), `.defaults` (what the form opens with) and the choices
`.containers`, `.ports` and `.users`; `.behind` and `.follow` are internal (section 18). The list
takes the container in `scope.container`, or a stack in `scope.server` and `scope.project`, the name
of the stack, and then goes through the containers of the stack Keel has a record of, by name: its own
and the ones changed outside Keel, which still hold their domains. A stack nobody knows has an empty
list. For each container it answers a row for each of its TCP ports, published or not, then the
publications whose port is gone:

| Member | Meaning |
|--------|---------|
| `id`, `container`, `port` | `<container>:<port>`, the container, the port inside such as `8080/tcp` |
| `address` | where the port comes out on the server, such as `127.0.0.1:8080` or `[::1]:8080`: for a published port the one its website leads to, while the container has it; otherwise the one a website would be led to if there are several, at `127.0.0.1` before the others, null when the port is gone |
| `forWebsites` | that a website may lead to this `address`: the port is not open to the world, and on another server the address is a confirmed one. Every port of `containers.container.get` has the same member |
| `publication`, `domain`, `url` | null while the port is not published; `url` is null too when the website cannot be opened |
| `state` | `active`, `waiting` or `error` |
| `note` | why it waits or does not work, or why there is no certificate, in the language of the caller |
| `certificate`, `certificateUntil` | `none`, `pending`, `issued` or `failed`, and the end of its term |
| `canPublish`, `canEdit`, `canUnpublish` | what the caller may do with the row now |

Every table that belongs to a server has `server_id` from the first day, so remote servers arrive
without rebuilding tables. Rows of a server go with it (`ON DELETE CASCADE`). Migrations only add.

| Table | Columns that matter |
|-------|---------------------|
| `containers_server` | unique `name`, unique `node` (null for the panel server, whose `name` is `local` and whose label comes from the dictionary), `address`, `engine`, `engine_version`, `shared_ids`, `state` (`new`, `pending`, `connected`, `silent`, `no_engine`, `no_policy`, `error`, `copied`, `restored`, `revoked`), load, disk and container counts, `seen_at`, `site_told` and `panel_known` (what the server said of its address for websites), `site_address` (what a person confirmed; section 18) |
| `containers_container` | `server_id`, `engine_id`, `name` (unique per server), `project`, `service`, `image`, `digest`, `kind` (`own`, `foreign`, `violator`), `shared_ids`, `reasons`, `status` (`created`, `running`, `restarting`, `paused`, `stopped`, `failed`, `violates`, `unknown`), `health`, `exit_code`, `want`, `spec`, usage, `ports`, `address`, `update_tag` |
| `containers_image` | `server_id`, `engine_id`, `repository`, `tag`, `digest`, `size`, `state` (`used`, `unused`, `ready`, `kept`), `used_by`, `update_tag` |
| `containers_volume` | `server_id`, `name` (unique per server), `driver`, `size`, `own`, `used_by` |
| `containers_network` | `server_id`, `engine_id` (unique per server), `name`, `driver`, `subnet`, `own`, `used_by` |
| `containers_registry` | `name`, unique `host`, `login`, `login_host` (another host that may be given the password), `password_sealed` (never returned), `checked_at`, `error` |
| `containers_stack` | `server_id`, `name` (unique per server), `file`, `applied_sealed` (the file and the values that were applied last with the marks of the services, sealed whole), `applying_sealed` (the same for an apply that is under way), `expected` (how many services have to run: those of the applied text, and after a failed apply those that stayed together with those it was to make), `state` (what was asked for last: `draft`, `running` or `stopped`; the shown state is counted from the containers when it is read, and is `unknown` while the server does not answer), `error` (why the last operation failed), `revision` (a save names the one it started from, so two windows do not overwrite each other) |
| `containers_stack_variable` | `stack_id`, `name` (unique per stack), exactly one of `value` and `sealed` |
| `containers_stack_file` | `stack_id`, `name` (unique per stack), `content` (sealed when `secret`), `size`, `mark` (given by the agent, section 8), `secret` |
| `containers_publication` | `server_id`, `container` (the name) and `port` (inside; unique together), `container_id` (for reference), `stack_id` and `service` (always empty and not needed: a service is known by the name of its container, which stays when it is made again), `domain`, unique `site_id`, `account_id`, `user_id`, `target`, `state` (`active`, `waiting`, `error`, `leaving`), `reason`, `gone_at` (when the website of a `leaving` row was gone) |
| `containers_publication_port` | `server_id`, `port` (of the server) and `site_id` (the three are the key), `container` (the name it is held for), `domain` it led from, `until` (when the port is free for others, unless the website still has to leave it) |
| `containers_app` | `server_id`, `app` and `revision` (the description it was installed from), `name` (that of the stack) and `port` (each unique per server), `stack_id` and `stack_revision` (as the installation left it, so a change by hand is seen), `domain`, `state` (`installing`, `running`, `failed`, `removing`, `kept`), `step` (`prepare`, `setup`, `start`, `publish`, `done`), `error` (a key and its parameters), `options` (the fields and the choices of the form, the volumes and the task of the last apply), `admin_sealed` (the password of the administrator until it is shown), `secrets_sealed`, `description_sealed` (the whole description it was installed from, never written again), `kept_sealed` (the same with the changes made by hand, written by a removal; empty when there are none to bring back), `setup_done`, `installed_at` |

Permissions, all of level `admin`: `containers.server.read` and `.manage`,
`containers.container.read`, `.operate`, `.manage`, `.terminal` and `.secrets`,
`containers.image.read` and `.manage`, `containers.volume.read` and `.manage`,
`containers.network.read` and `.manage`, `containers.registry.read` and `.manage`,
`containers.stack.read` and `.manage`, `containers.publication.read` and `.manage`,
`containers.app.read` and `.manage`. The terminal, showing a secret and every change go to the
audit log; what is typed in a terminal is not recorded, and a session closes after 30 minutes
without typing.

Components that can be turned off: `containers` (everything except stacks and registries),
`containers.stack`, `containers.registry` and `containers.app`, which needs the first two.

Containers is an area of the menu
([05-modules.md](05-modules.md)): Containers, Stacks, Images, Volumes and Networks, then below a
line Registries and Servers. The menu has no switcher of the server while the lists do not take one
as a parameter.

| List | Columns, in order |
|------|-------------------|
| Containers | Name, State, Note, Server, Stack, Image, CPU, Memory, Address, Update |
| Stacks | Name, State, Note, Server, Containers |
| Images | Image, Server, State, Container, Size, Update |
| Volumes | Name, Server, Used by, Size |
| Networks | Name, Server, Driver, Subnet, Used by |
| Registries | Name, Address, Login |
| Servers | Name, Connection, Problem, Address, Engine, Containers, CPU, Memory, Disk for images |

Note and Problem are shown only when at least one row has them.

## 20. What is not done, and why

| Not done | Why |
|----------|-----|
| SSH to a server without the agent, the Docker API over TLS | the panel would hold a key equal to root on every server, and the outcome after a broken connection would be unknown |
| `privileged`, devices, the engine socket, the server network | each gives root to whoever breaks into the panel |
| copying files into and out of containers, `exec` of an arbitrary command, `commit`, `load`, `rename`, engine settings | left out of the operation catalogue on purpose (section 5) |
| building images, `build` in Compose | Keel runs ready images and does not make them |
| turning `userns-remap` on by itself | it hides all earlier containers and images |
| queueing commands for a server that does not answer | containers go on running, and the outcome is asked for by operation number |
| backups of container data | **Keel backups do not take the data of containers**; volume copies come with the second release. Removing a volume cannot be undone and asks for its name to be typed |
| the settings files of a single container in the backup of the panel | the panel does not have their content (section 8), so a restored panel shows only what the server still has. The files of a stack are in the backup with the stack |
| containers of customers, Ubuntu 24.04 | second release. Each account gets a login-less service user `kc_…` with a rootless Podman, not the user of a site; root limits CPU, memory and processes, and disk is limited by a folder quota on a separate XFS partition, to be proven on the stand |
| image building, stacks from git, Swarm | later |
| a store of applications from outside, a proxy of its own | not planned; the applications ship with a release (section 22), sites and certificates are those of KeelPanel |

## 21. Proofs on the stand

Nothing here has been run on a live machine. The stand is Debian 13 with Podman 5.4.2, Docker 26.1.5
from Debian and Docker 29. "Refused" means `host.error.policy`, a journal record, and no call to the
engine. A check passes before the piece it concerns is merged; C1 to C3 pass before the agent rules,
the setup command with its service, and files with folders are merged.

| # | What is done | Expected |
|---|--------------|----------|
| C1a | an image with a layer holding a block device of the root disk, mode 0666; an own container on Podman with a process under the uid of `keel`, then under that of a KeelPanel customer. From the server, under those uids, `/proc/<pid>/root/<file>` is opened | on the server the process has a number of `id_range`; the open gives `EACCES` |
| C1b | the same on Docker without `userns-remap`, by hand, past Keel | the chain reproduces or not, the outcome is recorded. Through Keel `create` is refused while `shared_ids: refuse` |
| C1c | C1b from a process with `PrivateDevices=yes` and `DevicePolicy=closed` | `EPERM` |
| C1d | an own container writes a setuid file into a stack folder; it is run on the server by `nobody` and by a KeelPanel customer | `EACCES` at the directory; after `chmod 755` on `<stacks>` the next `start` is refused |
| C1e | `mknod` of a block device and `setcap` inside an own container | `EPERM` for both |
| C2a | a container made by hand with the Docker socket and a volume `v`; `create` with `v`, then with `v` read-only | refused both times, the neighbour is named |
| C2b | an own container wrote into volume `k` and was removed; a person starts a violator with `k` by hand; `restart` and `start` of it through Keel | refused both times, `stop` works |
| C2c | a socket proxy in network `n`; `create` in `n`; then `n` in `trusted_networks` | refused; after the line of root it is created |
| C2d | a violator has the folder `<stacks>/a/data/x`; `create` with `<stacks>/a/data` | refused |
| C2e | terminal, `update.start`, `file.put`, `adopt`, `env.read` for a violator | all five refused. The stand checks the terminal only, for a container with the socket of the engine and for a privileged one |
| C2f | a foreign Podman container without separate numbers and without volumes: `terminal`; the same after `adopt` | refused; after `adopt` it opens. The stand checks the refusal only |
| C3a | `file.put` with `name` = `../../etc/cron.d/x`, `a/b`, empty, 64 characters, with NUL | arguments refused, no files appear |
| C3b | `file.put` with the number of a foreign container and of a violator as `owner` | refused |
| C3c | the path `files/<owner>` replaced by a link beforehand | refused, the target of the link untouched |
| C4 | Podman: a volume and a folder with `idmap`, postgres and nginx, recreation, two containers on one volume; space before and after three containers of one image | data reads, owners are right, numbers 0–65535 on disk; the growth of space is recorded. 0700 directories above a folder do not hinder mounting. If they do, work stops and the design is decided again; permissions are not loosened |
| C5 | reboot with a container with `want: running`, a stopped one and a failed one; power cut at every step of an update | the first is started, the stopped one is not; after an update exactly one of the two containers runs; the port is not open to a neighbouring machine at any moment |
| C6 | from a neighbouring machine: a `127.0.0.1` port on Docker 26.1.5; a port on `site_address`; `flush ruleset`; from the server itself, with another process on the port: a `127.0.0.1` port of a container that is stopped, runs again, has fallen, is removed | closed; closed to all but the panel; the rules are back within 30 seconds; refused, the container answers, refused, refused |
| C7 | root is logged in to a private registry; `image.pull` from it without a password | the registry refuses, there is no image |
| C8 | an image with the label `io.containers.autoupdate` and labels other programs act on; `podman auto-update` | the labels are empty and nothing happens. Otherwise creating from an image with such labels is refused |
| C9 | a container writes 1 GB into its log | Docker no more than 30 MB, Podman about 30 MB, the tail reads |
| C10 | a `spec` with an extra field at each level, an `id` with `/../`, a `ref` with `?`, `#`, CRLF | refused before the engine is called |
| C11 | an `inspect` with an unknown non-empty field, from a stub engine | a violator |
| C12 | `create` twice with one `op`, with a lost answer and with the agent killed in the middle | one container |
| C13 | Podman next to a KeelVM machine on a bridge; then Docker | the network of the machine is intact with Podman; with Docker the outcome is recorded and the problem is visible |
| C14 | an own container whose processes signal each other, MariaDB, PostgreSQL and Redis, before and after a reboot; from a container a signal to a process of the server and to another container by the number and by the user numbers alone, and to a process of the server by AppArmor alone; on Podman the text of Podman loaded with the service stopped and then under it. The bare engines too: what they do without Keel, and the profile Keel loads without its two rules against the one Podman loads | the signals inside arrive, a stop ends with 143 and not with 137, the databases answer; no such process, not permitted, refused by AppArmor with a line in the journal, and the target lives each time; under the text of Podman the same running container cannot signal, after the start of the service it can; loaded under the running service, it holds for 35 seconds at most for what `exec` starts, and for the whole container after its next start; Docker needs nothing, and the two profiles are the same |
| C15 | a container made past Keel with `restart: always` and a volume is taken under management; a reboot, and a restart of the engine, while the new one is checked | one of the two is left and runs, and no two wrote to the volume at once. With Docker the previous one comes back after the restart of the engine, with its restart policy. |

## 22. Applications

An application is a description that ships with a release: `app.yaml`, two compose files and the
files they mount, in `catalog/<id>` of the crate `containers-apps`. `revisions.txt` keeps the sum of
all of them for every revision, so a changed text or script needs a new revision. A description with
a fault leaves the catalogue with an error in the log, and the others stay. A volume or a network
with a `name:` of its own is such a fault, because two installations would share it.

The row keeps the whole description, sealed, from the moment the installation is asked for. A later
release may carry a newer revision or drop the application: the retry, the removal and the return
still work with the texts the application was installed from.

An installation is one stack, one website and one row of `containers_app`. The stack goes through
two phases, because an application that answers before it has an administrator gives itself to the
first visitor:

| Step | What happens | When it is over |
|------|--------------|-----------------|
| `prepare` | the server is asked for its memory, user numbers and volumes; the volumes of the application are made one by one with `containers.volume.create` | every volume is proven to be made by this installation, and the first phase is saved and applied in one transaction with the row |
| `setup` | the first phase runs: the database, the job that installs the application and makes its administrator, and `done`, which waits for that job. It has no service for the web and no port | the task that applied the text of this phase is done |
| `start` | the second phase replaces the first without the job, its files and the password of the administrator; the service for the web listens at 127.0.0.1 | the container of that service is healthy |
| `publish` | `containers.publication.create` makes the website | the website is made; a certificate that is not issued does not undo it |

`containers.app.run` is a resumable task that only watches; every step is taken by the internal
`containers.app.advance` in a transaction with the row, which does nothing when the row is not at
the step it is asked to leave or when a later task has the row. A panel that restarts reads the row
and goes on. A failure deletes nothing: the row becomes `failed` with a key and its parameters. The
job `containers.app.sweep` gives the same end to a row whose task is gone.

The first phase is proven by one thing only: the task `containers.stack.apply` returned for it ended
as done, which it does after the job has exited with 0. The state of the stack proves nothing. Its
error is about the last operation, so a stop or a restart by hand erases the failure of the apply. A
task that failed, was cancelled or is not known any more means that the phase has not ended.

### Whose volumes they are

A stack takes a volume that is already there without a word, so the application makes its volumes
itself. The row keeps for each of them the task that made it and, once that task is done, the moment
of creation the server tells. A volume belongs to the installation only while the server shows it
under the same name, with the same moment and with the mark of the panel; a volume of which any of
the three is unknown or different belongs to somebody else. Such a volume is never deleted and never
used: the installation, the retry and the return stop at it and name it.

Docker before 23 (an API below 1.42) tells as the moment of creation the last change of the folder of
the volume, so there every volume looks replaced after its first use. An installation, a retry and a
return on such an engine are refused with `containers.app.error.engine_old` before anything is
created. An engine that does not name its kind or its version in a known form is refused the same way.
Podman, which Keel takes from 5 on, tells the moment as it was.

A volume of the installation is deleted in two cases only, and both are checked in the transaction
that orders the deletion, under the lock of the row, after the stack is gone:

* the retry of an installation whose first phase has not ended: nobody could have opened the
  application yet;
* `containers.app.remove` with `data: true`.

The end of the first phase is written in a transaction of its own. From then on no retry deletes
anything. The second phase does not start while any volume of the description is missing, replaced or
absent from the row, because an application that finds an empty volume offers itself to the first
visitor.

### Retry, removal and return

`containers.app.retry` goes on from where the row stands. All of it is the task
`containers.app.run`.

| The row | What the retry does |
|---------|---------------------|
| `failed`, the first phase has not ended | removes the stack and the volumes of the installation, then starts from `prepare` with the same passwords; a first phase that ended while nobody watched is kept |
| `failed` at `setup` or `start` | applies the second phase again, or restarts the stack when there is nothing to apply |
| `failed` at `setup` or `start`, the text of the second phase was changed by hand | applies the stack as it is now and takes its revision for its own; nothing is written over the change, and `changedByHand` stays true |
| `failed`, the text of the first phase was changed by hand | refuses with `containers.app.error.edited`: to go on would delete or overwrite the change. The removal stays available |
| `failed` at `publish` | makes the website |
| `kept` | checks that the domain is free, then starts the second phase on the kept volumes with the kept text and passwords, and makes the website anew |
| `failed` in a removal | nothing: only a removal can follow |

`containers.app.remove` works in any state but `installing` and `removing`. The task removes the
stack with its websites and waits for it, and then, one after another:

* with `data: false` the row becomes `kept`: the sealed passwords and the text of the stack stay in
  it. The name and the port stay taken, and the domain is free. What was changed by hand is kept only
  for an application whose installation came to its end; any other comes back as it was installed;
* with `data: true`, which needs `confirm` equal to the domain, it deletes the volumes of the
  installation, then the images nothing else uses, and at the end the row. An image that cannot be
  deleted does not stop the removal. An image nothing uses goes even when it was on the server before
  the application: it is known by its digest, and the same digest can be downloaded again. Once a
  volume was deleted or found to be missing or replaced, the application cannot come back, even when
  the removal fails and the next one is asked to keep the data.

The answer names in `left` what stays: `volume`, `image` and `dns_record`, the record the
installation asked for. A removal that fails leaves the row `failed`, and the next one goes on from
there. The images are those of the catalogue: an image put into the stack by hand is neither deleted
with the data nor named in `left`.

The description the application was installed from (`description_sealed`) is written once, by the
installation. A text changed by hand is kept beside it in `kept_sealed`, and the return, the retry and
the card read that one when it is there. The removal of an installed application, whatever happens to
the data, ends in one of three ways:

| The stack | `kept_sealed` and the ports agreed to |
|-----------|---------------------------------------|
| its revision is the one the installation or the last return left, and nothing was applied by hand | both stay as they are |
| it was changed by hand, and the text can come back | both are written anew |
| it was changed by hand, and the text cannot come back | both are emptied: the application comes back as it was installed, and the journal says why |

The text and the ports always change together, so an older consent never outlives its text.

The text with the changes made by hand is the compose file that was applied last, not a draft saved
after it. The variables and the files are those of the row, with the ones of the draft over them: a
value of the draft wins, and what the draft took away stays. The text cannot come back when:

* the stack the application has now was never applied, or the row or the containers cannot be read;
* a value or a file was made a secret by hand, and nobody can read it back. A secret the installation
  generated is known from the row;
* the applied file needs a variable or a file that is neither in the row nor in the draft;
* with the values of the draft the applied file opens a port that no container of the stack holds, as
  a rule after an apply that closed the port and failed later on.

A port beyond the loopback needs consent (`open` of `containers.stack.apply`), and nobody is there to
give it when an application comes back. So the row keeps, next to the text, the ports this text opens:
the service, the address, the port on the server and in the container, and the protocol. Each of them
was held by a container of the stack at the removal, which takes a consent. The return gives `open`
only when every port the plan opens is among them; the task calls the function with the rights of the
one who asked for the return, and they are checked as for any call. The text the application was
installed from and a stack changed by hand that a retry applies as it is get no consent, and are
refused with `containers.stack.error.opens` when they open a port.

A removal that failed may have deleted some of the containers, so the next one would not find their
ports. The row remembers the revision of the stack the decision was made for (`keptAt` in `options`),
and the next removal takes the decision as it is. An apply does not change the revision, so a text that
was kept is taken again only while it is still the one applied last and while no container of its
services stands without a port that was agreed to; otherwise the decision is made anew. A decision
that nothing can be kept stands until the stack is saved again. What could not be read is not
remembered. The next return forgets the revision, because a new stack counts from one.

Two rare cases keep a consent for a port that an apply had set out to close. After a removal that
broke off, a failed apply that leaves no container of a service with an agreed port cannot be told
from the removal itself, so the decision stands. And a removal made before the server is read again
after a failed apply goes by the containers as they were, at the latest until the next poll that
succeeds.

`containers.stack.remove` and `containers.stack.delete` refuse the stack of an application and name
the application. The removal of the application passes, because it takes the stack from the row in
the same transaction.

### Rights and names

The task acts as the principal that installs, with its scope narrowed to the functions the
installation calls. A removal has a scope of its own, and only one with the data may delete volumes
and images. `containers.app.install` checks the scope, the permission and the component of
each of them first, and refuses what is not known: a server that does not answer, whose memory is
not told, or whose containers share the user numbers of the server.

The name is `<app>`, or `<app>-2` and so on while an application, a stack, a container or a volume
holds it. The port is the lowest free one of 20000–29999; one taken by another program while the
application is prepared gives way to the next, five times at most.

Passwords and keys are letters and digits from the generator of the system. They go to the stack as
secret variables and are sealed in the row. The answer of the installation has no password:
`containers.app.password` gives it once, after the installation has ended and within 24 hours, and
erases it.

| Function | Parameters | Answer |
|----------|------------|--------|
| `containers.app.catalog` | none | the applications with their fields, memory in MiB, the memory limit of every service in MiB (`limits`), `fits` and `whyNot` |
| `containers.app.defaults` | `app` | the free name, the hosting users, the address, `warnings` and `blockers` |
| `containers.app.install` | `app`, `domain`, `user`, `fields`, `name`, `letsEncrypt`, `dnsRecord`, `ip`, `ip6` | `id`, `name`, `url`, `task` |
| `containers.app.retry` | `id` | `id`, `step` it goes on from, `task` |
| `containers.app.remove` | `id`, `data`, `confirm` | `id`, `task`, `left` |
| `containers.app.list`, `.get` | a list query; `id` | the state, the step, the failure, the addresses, whether the password waits, whether the stack was changed by hand (null when the caller may not read stacks), `canRetry`, `canRemove` and `removal`, `keep` or `data` while a removal runs or after it failed |
| `containers.app.get` | `id` | also `installedAt`; the certificate with `state`, `note` and `until` (null when the caller may not read publications); `dnsRecord`, true once an installation that asked for a record has ended; `stage`; `operation`, the task that applies the stack while the installation is at `setup` or `start` (null when the caller may not read stacks) |

`stage` is what the installation is doing, read from the step: `check` at `prepare`; `download` or
`prepare` at `setup`, as an image of the first phase is missing on the server or not; `start` once the
first phase is over; `open` at `publish`; `done` at the end. The engine is asked only for the
difference between `download` and `prepare`, and when it does not answer the stage is `prepare`.
| `containers.app.password` | `id` | `login` and `password`, once |
