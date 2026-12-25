# 13. Cluster of nodes

How one installation manages several servers: the milestone M8 of [../plan.md](../plan.md). What a
function may do with a node is in [06-host.md](06-host.md), "Choosing the node"; this document is
about the node itself: how it joins, how the panel reaches it and what it does on its own.

## Names and certificates

Written with its step.

## Enrolling a node

Written with its step.

## The session

Written with its step.

## Tunnels

Written with its step.

## Who calls the agent

The agent has one socket, and what a caller may do follows from who connected, never from what the
request says. The uid comes from the operating system (`SO_PEERCRED`) and is compared in this order:

| Peer | Caller | May call |
|------|--------|----------|
| the admitted account (`--user`, `keel` by default) on the server of the panel | `kernel` | everything but the operations kept for the console |
| the same account on a node, a host where `/etc/keel/node.yaml` exists | `link`, the service that carries the calls of the panel | the same |
| root | `console` | reads and the operations kept for the console |
| any other uid | nobody | nothing: the connection is closed and the refusal written to the journal |

The admitted account is compared first, so an agent whose admitted account is root itself, as in a
test, has a kernel and no console. `keel privileged` looks for the file once, when it starts
(`--node` names another path); when the look fails for any reason but the absence of the file, it
does not start, since it does not know whose calls it would answer. The link is trusted no more than
the kernel: the agent sees one uid and cannot tell the service from the panel whose bytes it carries.

A call outside the table is refused with `host.error.policy` before the policy of the product is
read, before any lock and before the handler. The records of operations, the late ones included, and
of frames the agent cannot read carry the caller beside `peer_uid`, the uid that connected, as
`caller=kernel`, `link` or `console`; the records of a refused uid and of the processes ended with an
account have no such field. The `actor` is still what the request claims.

A handler reads who connected from `AgentScope::caller()`. `caller_uid()` does not tell that: it is
always the uid of the admitted account, at the console too, so a file handed to it can be read by the
panel whoever asked for the file.

### What is kept for the console

Some things a panel must not be able to do, because a panel may be taken over: emptying the trash
before its time, or starting a machine that the panel says runs elsewhere. Such an operation is made
with `at_console()`:

```rust
r.contribute(AgentOp::on_object::<Purge, Purged>("vm.trash.purge", |args| args.machine.clone(), purge).at_console());
```

It takes its lock, its limit and its policy class like any other, so the product still needs the class
in `agent.yaml`; only the caller differs. The console in turn changes nothing else: an operation that
takes the lock of the host or of an object, the built-in ones and those of plugins included, is
refused to it. Root could do the same by hand; the refusal keeps a slip at the console away from work
the panel believes it alone does. A stream is never handed to the console, and an operation that is
both a stream and kept for the console stops the agent at its start.

### keel agent

`keel agent <command>` is the console: it runs as root, needs neither the panel nor the database, and
speaks to the agent over the same socket, because the locks and the running work live in the memory of
the agent and a second writer would go around them. Another uid is told to run it as root. The command
checks that the uid serving the socket is its own, root's, before it sends anything: `/run/keel`
belongs to the account `keel`, which could put a socket of its own in the place of the agent's.

A product brings a command as it brings an operation:

```rust
r.contribute(AgentCommand::new("vm", "trash", "List or empty the trash of this host", |console, args| {
    let trash = console.call("vm.trash.list", json!({}))?;
    shown(&trash).iter().for_each(|line| console.say(line));
    Ok(())
}));
```

`call` sends the operation under the product of the command, with the actor `console` of the level
`service` and one request id for the whole command. `say` prints one line, `ask` puts one question,
and the control characters of both are escaped, the line break and the tab among them, so the name of
a guest can neither steer the terminal nor draw a line or a question of its own; a command with more
to say calls `say` for each line. `ask` reads a line from `/dev/tty`, never from the standard input,
and answers `None` when there is no terminal, which a command that asks before it destroys something
takes for a no. The arguments after the name reach the command as they were typed. The exit code is 0,
1 when the command failed and 2 when there is no such command.

`keel agent --help` lists the commands of the agent and of the products this binary carries. A name is
a lowercase letter followed by lowercase letters, digits and `-`; two commands of one name, or one with
the name of a command of `keel agent` itself, stop the agent at its start and `keel agent` with it.

`keel agent status` prints whether the agent answers and the versions `bin/current` and `bin/previous`
point at, then the block of every product. A command of a product named `status` is that block: it adds
to the output and replaces nothing, and each product has one of its own. When the agent does not
answer, the versions and what the products read from files are printed all the same, and the exit code
is 1. It is 1 too when the block of a product fails while the agent answers; the other blocks are
still printed. Every product the binary carries is asked, and one without a section in `agent.yaml` is
refused with `host.error.policy`, so a block that is not to fail there takes that answer itself.

## What a node knows

A host is a node while `/etc/keel/node.yaml` exists. The file is root's, mode 0600, and enrolling the
node writes it. The service of the link is not root: systemd hands it a copy (`LoadCredential=`), and
it cannot change the file:

```yaml
version: 1
panel: panel.example.net:1501
ca: sha256:<64 hex digits>
instance: null
node: null
release_key: null
```

`panel` is the address the node calls and `ca` the fingerprint of the authority it trusts;
`instance` and `node` are the numbers of the installation and of this node, empty until an
administrator has approved it; `release_key` is a path to the key of a rehearsal channel. The agent
uses `node` alone, and never reads the identity of the node: keys, certificates, the number of the
session and its proof belong to the link.

**The agent reads the file once, when `keel privileged` starts.** Whoever writes, changes or removes
it restarts that service, or the agent goes on as what it was. A file that is there and is not
understood keeps the agent from starting: a version other than 1, a field it does not know, a number
that is not one or is not in capitals, an empty file, a symbolic link. It must not take itself for
the server of a panel, where no call has to name a node. A node without a number has the file above,
with `null` in place of the numbers.

### The number in a call

The request has an optional field `node`. The kernel never sends it to its own server, so a frame
there is what it was before there were nodes.

| Caller | `node` in the request |
|--------|-----------------------|
| `kernel`, `console` | absent |
| `link` | the number of this node; it may be absent in `host.node.facts` and `host.panel.seen` alone |

Anything else is refused with `host.error.policy`, and so is every call that has to name the node
while the node has no number yet. This is the first thing checked, before what the caller may do, the
policy, the locks and the handler, so a call that reached the wrong server does nothing there. The
journal carries `node=` in the records of operations and of unreadable frames. That number is the
node's own, from the file; a foreign one appears only in the `detail` of the refusal.

### Operations of the agent itself

Two built-in operations need no section of a product and no readable policy, because they are how a
node in trouble is seen at all. An argument they do not know is ignored, unlike in every other
operation, so a newer panel can tell an older node more. Neither is ever removed and no field changes
its meaning. They take no lock of the host.

| Operation | Callers | Arguments and answer |
|-----------|---------|----------------------|
| `host.node.facts` | `link`, `console`; the console of a server that is not a node too | none; the facts below |
| `host.panel.seen` | `link`, `kernel` | `{ recordedAt, term }` after the panel has written the node down in its database, or `{ revoked: true }`; answers `{}` |

| Fact | What it says |
|------|--------------|
| `run` | a new number for every start of the agent |
| `bootId`, `uptimeMs` | which boot of the server this is and how long it lasts |
| `version`, `previous` | the version of the agent that answers, and the one `bin/previous` points at |
| `arch`, `os`, `host` | the architecture, the name of the system and the name of the host |
| `ops` | every operation of the agent, built in and contributed, in alphabetical order |
| `policyError` | why the policy was not read, `null` when it was |
| `trial`, `held`, `lastUpdate` | what `trial.json`, `held.json` and `last.json` in `/var/lib/keel-agent/update` say: `{ version, from, armedAt }`, `{ version, by, at }`, `{ order, from, to, outcome, reason, at }`; `null` without the file, and empty fields when it is there and cannot be read |

What cannot be found out is `null`. A text is one line of at most 256 characters. Times are
milliseconds since 1970, here and in the files.

### The last contact

The link calls `host.panel.seen` when the panel says that it has recorded the node, not when a packet
arrives: a panel whose database is down is no contact. The agent keeps the last one in memory and in
`/var/lib/keel-agent/contact.json`, mode 0600:

```json
{ "version": 1, "recordedAt": 1800000000000, "bootId": "…", "uptimeMs": 86400000, "term": 3, "revokedAt": null }
```

`{ revoked: true }` sets `revokedAt` unless it is set already, and the next `recordedAt` clears it.
The file is replaced whole, once a minute at most and at once when `revokedAt` changes; when it cannot
be written the call answers `host.error.io`, the memory has the contact all the same, and the next
call writes again. A file that cannot be read when the agent starts counts as no contact, with an
error in the journal.

A handler asks `AgentScope::contact()`. Its `age` is counted by the uptime from the call of
`host.panel.seen` while the server has not been restarted since, so a clock that jumps does not change
it. After a restart the clock is all there is: the `age` is what it says since `recordedAt`, too
little when the clock is behind, and nothing when it has gone back behind `recordedAt`. `connected()`
is true for a contact of this boot not older than a minute and not revoked. On a node there is always
an answer, an empty one before the first contact. On a server that is not a node the answer is `None`
until something there calls `host.panel.seen`.

### A policy that cannot be read

On the server of the panel the agent does not start without its policy, as before. A node starts: the
panel must be able to see what is wrong with it. It answers the two operations above and refuses every
other one with `host.error.policy` and the reason, which `policyError` carries too. The policy is
read at the start, so after mending it `keel privileged` is restarted.

### A caller that has left

A call that waits for its lock is dropped when its caller closes the connection, or only its sending
half. The handler never runs, nothing is answered, and the journal has `outcome=abandoned` with what
the call `awaited`. Without this a command given up by the panel would run minutes later, after
whatever the panel decided instead. An operation that has begun is not stopped: it goes on to its end
and is recorded as ever. A request sent behind a waiting one on the same connection is kept for its
turn and goes with the connection. The agent keeps no more than one line of the largest size, 1 MiB,
behind a call that waits: past that the call is refused with `host.error.frame`, its handler never
runs, and the connection is closed.

### In the status

`keel agent status` prints the facts as the agent tells them and the rest from the files, so most of
it is there when the agent does not answer: under `link` the number and the panel, what the service
of the link wrote about its connection (`/var/lib/keel-link/state.json`), the last contact, at most a
minute behind the memory of the agent, and a revocation; then `trial`, `held`, the last update, and
whether the `policy` was read. Beside `versions` it names the version of the agent that answers when
that is not `bin/current`, which means the service was not restarted.

## Duties and tools

Written with its step.

## A call on a node

Written with its step.

## The registry

Written with its step.

## Doubt

Written with its step.

## The node service

Written with its step.

## Renewal

Written with its step.

## Checks of a server

Written with its step.

## Updating a node

Written with its step.

## Receiving a release

Written with its step.

## Rolling out

Written with its step.

## Modes and leaving

Written with its step.

## Between nodes

Written with its step.

## Failures

Written with its step.
