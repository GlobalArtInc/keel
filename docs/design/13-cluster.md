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

Written with its step.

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
