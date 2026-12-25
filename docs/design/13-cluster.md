# 13. Cluster of nodes

How one installation manages several servers: the milestone M8 of [../plan.md](../plan.md). What a
function may do with a node is in [06-host.md](06-host.md), "Choosing the node"; this document is
about the node itself: how it joins, how the panel reaches it and what it does on its own.

## Names and certificates

Everything the trust between a panel and its nodes stands on is one crate, `keel-link`
(`crates/link`), which knows neither Keel nor a database: its caller hands it an installation, a key
and a clock. The panel and the node use the same crate, so both ends of a rule are one piece of
code.

**Names.** An installation and a node are named by their ULIDs, which stay in capitals wherever they
are data and are lowercase inside a name:

| Who | Name in the certificate |
|-----|-------------------------|
| the panel | `panel.<instance>.keel.internal` |
| a node | `<node>.node.<instance>.keel.internal` |

The names exist only in certificates. They are never resolved, do not depend on the address of the
panel, and do not travel in the clear: the ClientHello carries no server name. A certificate names
exactly one party; a name of any other form belongs to nobody.

**The authority.** An installation has its own certificate authority: an ECDSA P-256 key and a
certificate for 20 years with the subject `Keel <instance>`. The key is the authority. Opening it
again takes the key and the installation, and the stored certificate is only compared with them: a
certificate of another key or another installation is an error at once rather than a handshake that
fails on every node. A certificate is read only from a text that holds that one certificate and
nothing else, so a key stored next to it by mistake is an error and never travels to a node.
Restoring the database together with its secret key therefore brings the link back without touching a
node.

| Certificate | Lives | Usage | Key |
|-------------|-------|-------|-----|
| panel | a year, in memory, issued at every start | server | made at the same moment, never stored |
| node | a year | client and server; the second is for a connection between two nodes | made on the node, never leaves it |

Every certificate starts a day before it is issued. The panel issues a node's certificate from the 65
bytes of the public key alone. There is no signing request: its signature would prove what the first
handshake proves anyway.

A **fingerprint** is the SHA-256 of the `SubjectPublicKeyInfo`, 64 hex digits, so it belongs to the
key and survives a renewed certificate of the same key. People compare its first 32 digits in eight
groups of four.

**TLS.** Only 1.3, and no session is ever resumed: a resumed one would skip the check of the
certificate. A side that is shown a certificate checks its chain and its name, and the protocol
agreed in ALPN decides what the connection is for. A connection that agrees on no protocol is closed.

| Protocol | The side that calls checks | The side that answers checks |
|----------|----------------------------|------------------------------|
| `keel-node/1`, a node and its panel | the chain up to the root it keeps, and the name of the panel of its own installation | the chain, the dates, and the name of a node of this installation; without a certificate the connection ends right after the handshake |
| `keel-enrol/1`, a server that is not a node yet | the last certificate of the chain has the fingerprint the administrator gave, the rest of the chain leads to it, and the name is that of a panel; the installation is read from that name | nothing: the caller has no certificate yet |
| `keel-peer/1`, two nodes | the chain, the dates, and the name of exactly the node it called | the chain, the dates, and the name of a node of this installation, which it reports |

The name matters as much as the chain, because the certificates of the nodes come from the same
authority: without it any node could answer as the panel. A failed check ends the handshake, so
nothing a new server has to say, its key included, leaves it before the panel is proven.

**The clock of a node does not decide whether it reaches its panel.** The dates of the panel's
certificate are not checked, neither by a node nor by a server that enrols: a machine with a dead
clock battery has to come back by itself, and the panel is the one that tells it the time. What this
gives up is small, since the key of the panel exists only in the memory of one process. The panel
does check the dates of a node, by its own clock, and two nodes check each other by theirs.

A passed handshake proves who the other side is, not that it is welcome. Whether a certificate has
been revoked or replaced is a row of the panel's database, looked up by fingerprint after the
handshake; there are no revocation lists, because only one party ever has to know.

**The proof of a session number.** The panel numbers the sessions of every node, and a node that
comes back names the last number it was given. A number the panel does not remember giving may mean
that its database was restored from an older copy, and that puts every node in doubt. A node must not
be able to say so on its own word: one that was broken into still holds a valid certificate, and a
large number would be enough to stop the whole cluster. So the panel gives each number together with
a proof. To the node it is an opaque text: the node keeps it next to the number and shows both.

The proof also says at which *term* the number was given. The term is a number of the panel that
grows with every restored database. Without it a proof would announce the same restore over and over:
each node that was switched off at the time would put the whole cluster in doubt again on its return.
The panel reads a number above zero like this:

| What the node shows | What it means | Doubt |
|---------------------|---------------|-------|
| no proof, or one that is not of this node and this number | nothing about the database | this node |
| the present term and a number above the last one given | the database was restored from an older copy | every node, and the panel moves to a higher term |
| a term above the present one | another panel, started from a copy of this database, manages the cluster now | none; the node is refused, and this panel changes nothing on any node until an administrator takes the cluster over |
| a term below the present one and a number above the last one given | that restore is already accounted for | this node, and its numbers go on from the one it showed |

Any other proven number says nothing about the database.

A term above the present one is not read as a restore. The panel whose server was thought lost comes
back with the term it had, while the restored one has already moved to a higher term. If the old panel
moved above that, it would take the cluster away from the new one merely by being switched on, and the
new one would answer in the same way.

The numbers of a node only grow while the authority stays the same, across a new enrolment under its
own number too. A proof does not expire, so if they started over, one from before the new enrolment
would name the present term and a number above every one given since, and that node alone could put
the whole cluster in doubt. A new authority proves none of the old numbers, so under it they may start
over.

The text is `<term>.<base64>`, and the code in base64 is an HMAC-SHA256 over five lines: a label of
the purpose, the installation, the node, the term and the number. None of them can hold a line break,
so no two records read the same. The key is not the key of the authority, which signs certificates
and nothing else, but one derived from it: the HMAC-SHA256 of another label under the PKCS#8 bytes of
that key. Nothing more has to be stored, and since a database is restored together with the key of
its authority, the numbers given after the copy was made are still proven, which is exactly when they
matter.

The proof of another node, number, installation or authority is refused, and so is one whose term was
changed; the comparison takes the same time wherever the two differ. The term is written in one way,
digits without a sign, a space or a leading zero. A term or a number outside 1 to 2^53 - 1 is an error
when a proof is made and proves nothing when one is checked. The nodes keep their proofs across every
update of the panel, so the labels, the five lines and the text stay as they are, and a test holds
them to a known key.

**Messages.** Both ends write one JSON object per line, at most 64 KiB, with the kind in `type`. An
unknown field and an unknown kind are skipped; an unknown reason of a refusal is read as unfamiliar
and never as one of the known ones. A longer line, a number outside 0 to 2^53 - 1 and a connection
that ends in the middle of a line are errors, and an error of reading names the place, not the text.
Keys, certificates and proofs do not appear in the debug form of any of these types.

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

The panel keeps its nodes in the system module `cluster` (`crates/system/src/cluster`). Every
installation loads it, and one without nodes gets no port, no menu entry and no certificate authority
from it before the first node is invited. A restore leaves its mark there all the same: the time of
it is what stops the unfinished work of a product, and a single server has such work too. Products
reach the registry through `keel_system::cluster::api` alone.

```yaml
cluster:
  listen: "[::]:1501"
  address: panel.example.com:1501
```

`listen` is where the panel will wait for its nodes, `address` the name and the port under which they
find it. The address has no default. It becomes a part of the command that installs a node, so
anything but a name or an address in brackets, a colon and a port stops the panel at its start.

| Table | Holds |
|-------|-------|
| `cluster_state` | one row, made by the first start: the term, when the database was last restored, whether the nodes have been put in doubt since, and the higher term of a newer panel if a node has shown one |
| `cluster_authority` | every certificate authority the installation has had, one of them `current` at most |
| `cluster_node` | the nodes, those that were removed included; the panel's own server is the one of the kind `local` |
| `cluster_admission` | the invitations and what a server sent in answer |
| `cluster_certificate` | every certificate ever issued to a node, by its fingerprint, and how it ended |
| `cluster_link` | what is known of the connection of a node; it changes every ten seconds, so it is kept apart from the row that decides what a node may do |

**The authority** is made by the first invitation. Its key is stored sealed with the secret key of
the installation, and appears in no log, error or debug form. A partial unique index leaves two
first invitations with one authority: the later one waits for the earlier and takes what it made.

An authority that does not open is `lost`: the database came from a backup without the secret key, or
the installation got another number. That is looked at in every start, in the ready hook, which a
backup and a restore never reach, so the throwaway key they run with cannot lose anything. The
problem `cluster.authority.lost` stands until the next invitation makes a new authority. Every node
has to be enrolled again then: the old key is gone, and with it the only thing the nodes trust.

**An invitation** lets one server in. `cluster.node.invite` takes a name for a new node or the number of
a known one and answers a key and a command. The key, `NODE-` and 16 symbols, works once and for 30
minutes. That answer alone shows the key and the command; the database keeps the SHA-256 of the key, and
the stored copies of the answer keep `***`. The command installs the node and names the panel and the
fingerprint of its authority, not the key, which the new server asks for. Without an address, or with a
port above 65535, nothing is made and the answer is `cluster.error.address`.

What the server sends in answer goes through one function, `apply`, called in a transaction. It reads
the key without a lock, so a stranger who guesses keys holds nothing up, and then decides under the
locks of the node and of the request:

| Refusal | When |
|---------|------|
| `key` | nobody was given this key |
| `used` | another public key was shown with it before |
| `expired` | the 30 minutes are over |
| `rejected` | an administrator refused the server, revoked the node, invited it again or replaced the authority, or the database was restored since the invitation |
| `instance` | the server belonged to a node of another installation |
| `node` | the server says it was another node than the one invited |
| `clock` | its clock and the panel's are more than 60 seconds apart |

A refusal changes nothing, so a server with a wrong clock does not spend the key. The first server that
passes binds the key to its public key, and its node becomes `pending`. The same key with the same public
key goes on where it stopped: it waits, or it gets the certificate that was issued meanwhile, even when
the 30 minutes are over. That makes a cut connection harmless; the certificate is of no use to anyone
without the private key. `standing` answers the same question for a server that is waiting on an open
connection, changes nothing and does not look at the clock again. What a server says of itself, its name
and its system, is shown to the administrator, so it is cut to 128 symbols of printable ASCII, and any
other symbol becomes `?`.

A known node may come back as a server that names no node at all: one that was installed anew has nothing
left to name it with. It is let in like any other, and `keep` in the open request tells the administrator
whether the server named this node.

An administrator then compares the fingerprint of the public key with the one on the screen of the
server. `cluster.node.approve` takes the fingerprint that was looked at, not only the number of the node:
when another server has taken the place of the first in the meantime, the answer is a conflict and nobody
gets a certificate. A node that is invited again stays `active` until the new server is approved, so
an invitation alone never takes a working node away. A `pending` node whose server was not approved within
the 30 minutes is shown as `invited` again.

A node has one open request at most. Inviting it again, refusing the server, revoking the node,
replacing the authority and restoring the database close it, and a closed request can never be approved:
a server that was waiting while its node was revoked would otherwise bring the node back with the key it
was revoked for. Closing a request also ends its 30 minutes at that moment, which is how a refused
request is told from an approved one: an approved one ends later than it was decided.

| Function | What it does |
|----------|--------------|
| `cluster.node.list`, `cluster.node.get` | the nodes that were not removed; one of them with its open request |
| `cluster.node.invite { name }` or `{ id }` | a key and a command, for a new node or for the return of a known one |
| `cluster.node.approve { id, fingerprint }` | issues the certificate, ends the older ones and lifts the doubt |
| `cluster.node.reject { id }` | closes the request; a node that was never approved is `invited` again |
| `cluster.node.revoke { id, name }` | ends every certificate; the name of the node has to be typed |
| `cluster.node.confirm { id }` | lifts the doubt of a restore, never that of a copy |
| `cluster.node.rename { id, name }` | the panel's own server can be renamed too |
| `cluster.authority.replace { name }` | makes a new authority; every certificate and every request of the former one ends, and every node has to be invited again |
| `cluster.take_over { name }` | makes this panel the one that manages the cluster again, see below |

All of them are for administrators. The last two concern the whole installation, and what has to be typed
is the host in `cluster.address`: it is the name under which the nodes know this panel. Each function that
changes something counts it and sends an event after the commit, `cluster.node.approved` for example. The
audit names the node of a call that concerns one node; the last two name none.

**A node** is `invited`, `pending`, `active` or `revoked`. Before a product puts work on it, it asks
`usable(tx, id)` inside the transaction that records the work. The answer is the node, or the first
reason against it:

| Refusal | Why |
|---------|-----|
| `cluster.node.error.unknown` | there is no such node, or it was removed |
| `cluster.node.error.revoked` | it was revoked |
| `cluster.node.error.pending` | it was invited and is not approved yet |
| `cluster.node.error.doubt` | it may be a copy, or the database is a restored one |
| `cluster.node.error.mode` | it is being emptied or is under maintenance |
| `cluster.error.replaced` | a newer panel manages the cluster; the panel's own server stays usable |

The rows of the node and of the state stay locked `FOR SHARE` until that transaction ends, so a
revocation waits for the work that has just been placed and the next question already hears of it.
Outside a transaction the lock would be worth nothing, and `usable` refuses. The refusals carry
neither the name nor the number of the node, because a customer may be the one who reads them.

`usable` does not ask whether the node is connected. A node that is switched off is usable, and so is one
that lost its certificate with a replaced authority: it stays `active`, but cannot connect until it is
invited again.

`local(tx, name)` answers the number of the panel's own server and makes its row on the first call;
there is never a second one. It has no certificate, is never revoked and is never in doubt.
`changes()` counts what happened to the connection, the approval, the mode and the doubt of any node.
Whoever changes a node counts it after the commit, since a reader woken earlier would find the old
row.

**A certificate** belongs to one node and one key. Approving a node issues it, ends every other
certificate of the node as `revoked` and lifts the doubt, in one transaction. The replaced ones are
among those: a replaced certificate shown again means a copy, and after a new enrolment nobody but a
copy could show one, so left as they were they would let it put the node back in doubt. The same key
gets the same certificate again until the node has used it, so an interrupted enrolment can be
repeated. A key that was used before, was revoked, or belongs to another node gets none: a copy holds
the key of the node it was made from, and approving that key again would lift the doubt from both.

Approving also takes back the last session number the node has proven, but never the last one it was
given: under the same authority that count only grows (see "The proof of a session number").

**The term and a restored database.** The term begins as the time in milliseconds at which its row is
made, by the first start of the module. So every backup taken after that carries the row, and the mark
of a restore is not lost on a server without nodes either. No authority is made without it, so a database
that can check a proof always has a term to compare it with. After that the term changes in three cases:
`keel restore`, a node that shows a proof the database does not account for, and an administrator who
takes the cluster over from a newer panel. All three lead to one function, which in one statement:

- moves the term to the largest of the stored one plus 1, the one it was told of plus 1, and the
  present time, so it grows even when the clock went back;
- forgets the newer panel, if there was one;
- closes every open request, and a `pending` node is `invited` again: the copy may hold a request that was
  refused after it was made;
- writes when it happened, which `restored_at` tells the products;
- puts every remote node in doubt as `restored`. A node may have been removed or revoked after the
  copy was made, and the restored database knows nothing of it, so an administrator confirms each.

A node already in doubt as `copied` stays so. Confirming lifts only the doubt of a restore, and
writing `restored` over the other one would let a machine with a copied disk back in by the click
meant for the honest ones.

`keel restore` calls the function from the restore hook of the backup source `cluster`, which runs
after the database is committed and the files of the archive are written. A restore that ends in
between leaves an older database in place, and the next start would take it for the present one. The
source therefore forgets the column `settled` of `cluster_state` ([05-modules.md](05-modules.md),
"update and backup"): the transaction that loads the database sets it to false, and only the function
sets it to true again. A start that finds it false calls the function itself, in the start hook of the
module, so every module that requires `cluster` starts after the nodes are in doubt and `restored_at`
is written.

A database put back past `keel restore`, from an image of the disk for example, carries no such mark.
Then the panel learns of it only when a node shows a number the database does not remember, and until
then a node that was removed or revoked since is taken for a good one.

**A newer panel.** A node that shows a proof of a higher term has been with another panel that was
started from a copy of this database, and `cluster_state.replaced_by` keeps that term. While it is set,
`usable` refuses every remote node with `cluster.error.replaced`, and the critical problem
`cluster.replaced` tells the administrator to choose. Either this panel is the old one and is switched
off, or it is the right one, and `cluster.take_over` makes it so: its term rises above the one it was
shown, every remote node is in doubt as after a restore, and the other panel in turn learns from the first
node it meets that it was replaced. Without `replaced_by` the function answers a conflict. The registry
itself can still be changed on such a panel: it invites, approves and revokes, and a server approved there
holds a certificate that the newer panel does not know.

What the source writes into the archive is the term, for people to read: the hook does not depend on
it, since a damaged file must not keep the nodes from the doubt. On a database this binary has not
migrated yet it writes no term, and the backup is taken.

A transaction that locks more than one of these takes them in this order: `cluster_state`, the
authority, the node, its request, its certificates, its link. The request is found by its key or its
number without a lock, and is read again under its own lock once the node is held. Whoever may write
`cluster_state` later in the transaction locks it for the write at once: two transactions that both hold
it shared would wait for each other.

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
