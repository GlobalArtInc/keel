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

A server becomes a node over `keel-enrol/1`: one connection to TCP 1501 of the panel, made by the
server, with JSON lines straight over TLS. The administrator gives it the address of the panel, the
fingerprint of the authority and a key; it makes its own key pair and keeps it across every attempt.

```
server {"type":"apply","key","publicKey","name","os","version","arch","boot","time","keep":{"node","instance"}|null}
panel  {"type":"waiting","time"}
panel  {"type":"approved","node","instance","certificate","authority"}
panel  {"type":"refused","reason"}
```

`waiting` comes at once and then every 20 seconds until the administrator decides; a decision reaches
the server within two seconds. Nothing but the first line is expected from the server. A server that
hears nothing for a minute takes the connection for broken and applies again with the same key pair,
and the panel answers it as it answered before: what the panel remembers is the application, not the
connection. The panel adds the time a server has been waiting to the `time` it named, so a long wait
does not look like a clock that is behind.

An approval is checked before it is believed: the authority in it has the fingerprint the
administrator gave, the installation is the one the panel proved to be, and the certificate was
issued by that authority to that node for the key this server made. Anything else is an error, and
nothing of it reaches the disk.

The panel agrees to `keel-enrol/1` only while somebody is invited, or was approved within the last day
and has not used the certificate yet, since a server whose connection broke between the two asks for it
again; otherwise the handshake itself fails, and a stranger learns nothing. While it does, anybody on the
network may connect, so:

| What | Limit |
|------|-------|
| connections that enrol | 16; the next one takes the place of the oldest that is not waiting for the administrator, one of its own network if there is any, and is turned away when all 16 wait |
| connections of one network that do not wait yet | 4; the next one takes the place of the oldest of them |
| connections of one key pair that wait | 1; a newer one replaces it |
| the application | 30 seconds after the handshake |
| a wrong key | answered after a second |
| messages of an unknown kind | one a second and 60 to spare |

### Installing a node

```
install.sh --node [--product <id>[,<id>]] --version <version> --panel <host:port> --ca sha256:<64 hex digits> [--key-file <path>]
```

The panel shows this command. The version is the one of the panel, because a node is never newer.

| Step | When it fails |
|------|---------------|
| 1. the server: root, Debian 13, systemd, no container, no panel, no other installation | nothing is changed |
| 2. the release, verified as for a panel | `/opt/keel` is removed; missing packages stay installed |
| 3. `keel agent check --stage bare` of that release, with the products | the same |
| 4. `/opt/keel/versions/<version>`, `/etc/keel` with the mode 0700, the system user `keel` | from here on everything stays, and the same command goes on |
| 5. `agent.yaml` with a `uid_range` alone | |
| 6. `keel-privileged.service`, enabled and running; `keel-link.service`, copied | |
| 7. what each product prepares: `keel containers setup` | the server is not enrolled |
| 8. `keel agent enroll` | the same command, or `keel agent enroll` itself, goes on |

The policy of a node grants no `services`, `file_roots`, `exec_allow` or packages, so a panel that was
broken into gets nothing on the node but what a product was given there. An `agent.yaml` left by a former
installation is therefore refused and not kept. The empty file `/opt/keel/node`, made before the release
is fetched, says that what follows is an attempt of a node and may be gone on with; without it an
`/opt/keel` is somebody else's installation. One attempt runs at a time, under a lock on
`/run/keel-install.lock`.

The same command with a newer `--version` updates the node ([09-operations.md](09-operations.md)). Three
versions stay on it, as on a panel: the current one, the previous one and the newest of the others.

`keel-privileged.service` gets the drop-in `keel-node.conf` with `OOMScoreAdjust=-900` there. It has no
`Type=notify` and no `WatchdogSec`: `keel privileged` does not notify systemd, and a unit that waits for
it would never start.

### keel agent enroll

```
keel agent enroll --panel panel.example.net:1501 --ca sha256:<64 hex digits> [--key-file <path>] [--name <name>] [--keep [--as-new]]
```

Root runs it on the server that is to become a node. The key is asked on `/dev/tty` or read from
`--key-file`, never taken as an argument, where every account of the host could read it, and it reaches
neither the disk, the output nor an error. The command prints the fingerprint of the key it made, which the
administrator compares with the one in the panel, and waits. By then the services of Keel are installed and
`keel-privileged.service` runs; what a product has to prepare on the server is done before this command,
because it is this command that opens the node for work.

It refuses a server with `/etc/keel/config.yaml`, which runs a panel, and a second `keel agent enroll`
beside the first. A server that has an identity already needs `--keep`, and so does one where a product
still keeps something: every `AgentHold` is asked, all of them for 10 seconds together, and one that does not
answer counts as one that holds.

| Step | What is on the disk after it |
|------|------------------------------|
| 1. `node.yaml` with the panel and the authority, without numbers | the agent knows after a restart that it is not on the server of a panel |
| 2. the key pair, into `/var/lib/keel-link/identity.pending.json` | every further attempt uses the same pair |
| 3. the request, until the administrator decides | nothing new |
| 4. the approval, checked, into the same file | from here on the command needs neither the key nor the panel |
| 5. `identity.json` | the node knows itself |
| 6. the pair and the approval leave that file, and `written` takes their place | from here on nothing touches `identity.json` |
| 7. `node.yaml` with the numbers | the agent knows which node it is |
| 8. `keel-privileged.service` is started again, `keel-link.service` enabled and started again | the node calls the panel |
| 9. `identity.pending.json` is removed | the enrolment is over |

Cut off at any point, the same command goes on from there. After step 6 it repeats
steps 7 to 9 alone: the link may run already and have counted sessions or renewed its certificate, so
`identity.json` stays as it is. The command says then that it used no key and did not ask the panel; to use
the key of a new invitation, as after a revocation, it is run once more with `--keep`. A break before the first `waiting` ends the command, because the address, the fingerprint
or the invitation is wrong; after it the command asks again every 5 seconds and gives up when the panel has
not been heard for 5 minutes. `expired` and `rejected` remove the pair, and the next request is made with a
new one; the panel says `rejected` too to a pair whose certificate was used or has ended; every other refusal keeps it. A pair made for another authority is not used.

`identity.pending.json` is `{ "version": 1, "ca", "written", "key", "approved" }`. `approved` is empty or
what becomes `identity.json`; once `written` is `true`, `key` and `approved` are both empty. It has the mode and the owner of `identity.json` and is read under the same rules.

**A server that comes back.** With `--keep` the request names the node and the installation of the present
identity, and the panel has to have made the key for that node. The products are not asked, and what they
keep stays. Nothing of the former node changes before the approval: step 1 is left out, so a node that still
works goes on working, and one that is not approved is what it was. With `--keep --as-new` the request names
nobody and the server becomes a new node: for a node that was removed from the panel, and for a server
whose identity is lost. An `identity.json` that cannot be read is no lost one: the command refuses before it
asks the panel and wants the file moved away. The new identity has the term 0, the session 0 and no proof, so it accepts any
term, one below the former included.

## The session

The node calls, the panel never does: a node may stand behind NAT and needs no open port. Over TLS
with `keel-node/1` runs HTTP/2 with the roles turned around: the node opened the connection, and the
panel sends the requests over it. The first is `CONNECT session`, and the tunnel it opens stays for as
long as the connection lives. A second one is refused with 429, a request of an unknown kind with 404.

```
node  hello    who it is, its term, number and proof, the start of the server and of the service, the facts of the agent
panel welcome  the term, the number of this session and its proof, or: refused with a reason
node  beat     every 10 seconds, and at once when asked; says whether the agent answers
panel ack      the answer to a beat; `recorded` says whether it is in the database
panel ask      wants a beat now
node  facts    the agent has restarted, and this is what it says of itself now
panel renew, node renewed, panel issued    a new certificate for a new key
both  bye      the reason of the end
```

`keel-link` holds these connections and decides nothing about nodes. The panel hands it a `Gate`,
which says whether a node is welcome, records what it says and issues certificates; the service on a
node hands it a `NodeSide`, which knows the agent and the disk.

**What a hello proves.** The node and the address come from the certificate and the connection. A
`hello` that names another node or installation ends the connection before the panel is asked
anything. One certificate has at most four connections that have said no `hello` yet, and the next one
takes the place of the oldest: a connection that says nothing keeps nobody out. After its `hello` a
certificate is greeted on one connection, and another is closed until there is a decision.

Both limits belong to the certificate and not to the node, because more than one certificate may carry
the name of a node: a former one lives on at the disk it was copied or thrown away with, and must not
be able to stand in the way of the present one. So two greetings of one node may run at the same time
when they show different certificates, and it is the `Gate` that puts them in order, in its database.

**The number is on the disk before the first beat.** The node checks the welcome in this order and
does nothing further when a step fails:

1. A term below the recorded one: the panel works on an older database. The session ends, and the
   number is not kept.
2. A number that is not above the recorded one: the session ends.
3. A proof of more than 256 characters: the session ends. Once it was kept, no `hello` that shows it
   might fit into a message any more.
4. The number and its proof are written and synced to the disk.
5. A greater term is recorded too, unless it is more than 5 minutes ahead of the clock of the node.
   Such a session goes on and the record stays as it was, so a term from the future cannot lock the
   node out later.
6. The first `beat`, which tells the panel that the number is known to this disk.

Two servers started from one copied disk are told apart by exactly this: the panel has seen a beat of
a number, and the copy comes back with a smaller one. A beat of a number that never reached the disk
would make the honest server look like its own copy. A write in progress when the connection breaks is
waited for before the next one begins, so an older number never lands on top of a newer one.

**An answer to `ask`** has to come from a node that is there now. A beat may have been waiting in the
buffers of a connection that died long ago, so the panel also sends a request the node does not know
and waits for its refusal: only both together are a yes.

**A slow database holds up nothing but the record.** What a node says reaches the `Gate` one at a time
and in the order it came, and while one of them is being written the session goes on reading, asks and
can be closed, so a node is never taken for dead because the database is busy. A beat or facts that
still wait their turn give it to newer ones, and only the beat that was written is acknowledged. A
write that takes longer than 10 seconds is dropped, and so is the one under way when a session ends.

**The end is noticed at both ends.** Each side pings every 10 seconds and gives the answer 20, so a
connection that froze without a word is seen within 30 seconds. The panel ends a session without a
beat for 30 seconds. The node ends one in which the panel has recorded nothing for 3 minutes and looks
its address up again: the panel may have moved. Whatever ended a session, a panic included, the panel
is told of it exactly once. A reason the node gave begins with `node: `, so a node cannot pass its own
word off as a decision of the panel. The service on the node hears of every end too, and of its own
stop.

**Calling again.** At once, then after 1, 2, 4, 8, 16 and 30 seconds, each up to 30 % longer so that
the nodes of a restarted panel do not arrive together. A session that lasted a minute starts the
pauses over. After a refusal the node waits a minute, after `revoked` an hour. `panel` is the word of a
panel that a newer one has replaced; a node that does not know it yet reads it as unfamiliar and waits
the same minute. The name of the panel is resolved for every call, and every address it has is tried.
Nothing in a `welcome` can change the address or the root of a node: such fields do not exist, and
unknown ones are skipped.

**A new certificate.** The panel asks with `renew`; the node makes a key, writes it down and sends the
public half; the panel answers with a certificate, which the node checks against its root, its name and
that key before it keeps it. It then ends the session and calls with the new one. The first recorded
beat makes the new certificate the only one, and a `renew` that comes before it waits for it. A node
that could not write the key down does not answer; the panel holds a renewal open for 5 minutes and may
then ask again. When the panel answers `unknown` to the new certificate, and to nothing else, the node
shows the former one once more, and if that is recorded, the new one is forgotten. `waiting` is the other
answer to a certificate the panel does not know
([A certificate the database does not know](#a-certificate-the-database-does-not-know)), and it is a duty
of the service on the node to take it for the same: whoever hears `waiting` to the new certificate tries
the former one.

**What a hostile node or stranger can take.** Every connection to the port is a stranger until it has
shown a certificate, and every node may have been broken into:

| What | Limit |
|------|-------|
| handshakes at a time | 64, 8 of one network (an IPv4 address or an IPv6 /64), 10 seconds each; when there is no place, the oldest is closed |
| handshakes from the addresses of known nodes | 32 places more, which strangers cannot take |
| from the handshake to `hello` | 10 seconds, and 4 connections of one certificate; the next one takes the place of the oldest |
| `beat` | one in 5 seconds and one to spare, besides those that were asked for; a silence saves up to three more, because a network that stood still delivers what it held back all at once; `facts` the same |
| messages of an unknown kind | one a second and 60 to spare |
| the wait for the database | 10 seconds for a beat, which is then not recorded, and 15 for a greeting |
| HTTP/2 | windows of 256 KiB for a tunnel and 32 MiB for a connection, 8 KiB of headers, 1024 faults against the protocol in the life of a session |
| `hello.agent` and `facts` | 512 operations with names of up to 128 characters, texts of up to 256 without control characters; the rest is cut off, and the node stays |

A node or a server that goes over a limit of its own connection loses that connection and no other.
Only where connections compete for places, in the handshake, before `hello` and before a server that
enrols waits for the administrator, does a newer one close an older.

## Tunnels

Every operation on a node is a request of its own over the connection of the session, `CONNECT agent`
or `CONNECT agent-stream`, and the node joins it to the socket of its agent. Operations share nothing
but the connection: a slow one does not hold up the next.

**A tunnel opens before anything is said.** The node first connects to `agent.sock` and only then
answers, so whoever was refused knows that nothing of the request has reached the agent:

| Answer | Why | What the caller is told |
|--------|-----|-------------------------|
| 200 | the agent took the connection | the tunnel |
| 429 | the node has as many tunnels as may be | `Busy` |
| 503 | the agent does not take a connection within 5 seconds, or the session is over | `Unreachable` |
| 404 | the node does not know this kind | `Unknown` |

The panel counts too and says `Busy` without asking the node. A node that answers nothing for 10
seconds, and a session that ended, are `Unreachable`. The node lets no tunnel through to its agent
before it has checked the welcome, but the tunnels do not wait for the number to reach the disk.

**`agent`** carries bytes both ways as they are: one line there and one line back. When the agent
closes its connection, the tunnel ends. When the panel ends its side or gives the call up, the node
closes the connection to the agent at once and breaks the tunnel, so a caller must not end its side
before it has the answer. An agent may refuse before it has read the whole request; the refusal is
passed on, and the node reads and throws away the rest for up to ten seconds, so a caller that is
still writing gets to read why.

**`agent-stream`** begins the same way. The agent answers with a line and hands a descriptor over
together with it; the node passes the line on, closes the connection to the agent and carries the
bytes of the descriptor from then on. What the panel sent behind its request goes to the descriptor
and not to the agent. The node takes exactly one line of up to 64 KiB and at most one descriptor, which
must be a socket of the stream kind and is closed on exec. An answer of `ok: true` without a descriptor,
two descriptors and a line that cannot be read break the tunnel, and the line is not passed on. An
answer of `ok: false` is passed on and ends it.

**The end of the panel gives the rest ten seconds.** When the panel ends its side of a stream, the node
hands on what has arrived and ends the side of the descriptor. Both directions have ten seconds from
then, whether anybody reads or not, and what is not through by then is cut off: the node breaks the
tunnel and lets the descriptor go. The same ten seconds are left to an agent or a product that takes
nothing more. A caller that drops a tunnel without ending its side breaks it, however much of what it
wrote is still unread, and the node closes its side at once. A caller that ends its side and then drops
the tunnel leaves it to finish: what was written goes on to the product for those ten seconds, and what
comes back is thrown away.

**The end of the product stops nothing the panel still sends.** The panel reads the end and may go on:
the product gets all of it, however slowly it reads. Only when the panel has sent nothing for ten
seconds does the node break the tunnel, which is an error to the next write of the panel.

**An end is no proof.** On the panel an end is always one the agent or the product made: a tunnel that
the node broke off, a connection that broke and a wire that froze, which is noticed within 30 seconds,
are errors to whoever reads or writes. On the node a socket knows no other word than the end, so the
agent and the product see an end in every one of these cases. And no end, at either side, says that
what went the other way has arrived. Hence three rules:

- an answer without the newline at its end is a break and never an answer;
- whoever carries data of a known length compares the length, and on the node always;
- whoever has to know that everything arrived does not end its side and waits for the word of the
  other one, and reads a tunnel to its end before dropping it: what a product has not taken within the
  ten seconds is lost without an error to a caller that is gone, and, when the product had ended its
  output before, also to one that still holds the tunnel.

| What | Limit |
|------|-------|
| operations at a time | 64 of one node |
| streams at a time | 32 of one node |
| bytes that wait for the wire | 64 KiB of a tunnel, at either end |
| unread bytes | 256 KiB of a tunnel; all the tunnels together have less than the 32 MiB of their connection |

The last row keeps the session alive: a reader that hangs stops its own tunnel at 256 KiB and leaves
room for every other and for the beat. Both ends copy what arrives into one buffer of the tunnel at
once and open its window only as the reader takes the bytes. So a stream that comes in pieces of a
byte costs what it weighs once it is copied. Neither end counts small frames: such a count would end
the session over tunnels that were given up while pieces for them were on their way. The windows bound
what a hostile node can make the panel keep; the frames not yet copied cost their headers on top.

The panel and the node both count operations and streams, and the node waits a second for a place,
because the panel may have closed a tunnel that the node has not let go of yet. A tunnel that was
ended and dropped keeps its place at the panel until the end of the other side has come, for at most
ten seconds. When that end came first, the place at the panel is free at once, because nothing tells
the panel any more when the node is through. While the product is slow to take the rest, the node
still holds its place for up to ten seconds, so the 33rd stream may be `Busy` by the word of the node.

The panel may give up any number of tunnels, also while the wire stands still. It remembers each for a
minute, longer than anything the node sent before it knew can be on its way, but no more than 65536 at
a time: while it remembers that many, those given up next are forgotten at once. What still comes for
a tunnel that nobody remembers is a fault of the node, and after 1024 faults, counted over its whole
life, the session ends.

## Who calls the agent

The agent has one socket, and what a caller may do follows from who connected, never from what the
request says. The uid comes from the operating system (`SO_PEERCRED`) and is compared in this order:

| Peer | Caller | May call |
|------|--------|----------|
| the admitted account (`--user`, `keel` by default) on the server of the panel | `kernel` | everything but the operations kept for the console |
| the same account on a node, a host where `/etc/keel/node.yaml` exists | `link`, the service that carries the calls of the panel | the same |
| root | `console` | reads and the operations kept for the console |
| any other uid | nobody | nothing: the connection is closed and the refusal written to the journal |
| no peer: a duty of a product, inside the agent | `agent` | the operations of that product but streams and those kept for the console, and the built-in reads ([Duties and tools](#duties-and-tools)) |

The admitted account is compared first, so an agent whose admitted account is root itself, as in a
test, has a kernel and no console. `keel privileged` looks for the file once, when it starts
(`--node` names another path); when the look fails for any reason but the absence of the file, it
does not start, since it does not know whose calls it would answer. The link is trusted no more than
the kernel: the agent sees one uid and cannot tell the service from the panel whose bytes it carries.

A call outside the table is refused with `host.error.policy` before the policy of the product is
read, before any lock and before the handler. The records of operations, the late ones included, and
of frames the agent cannot read carry the caller beside `peer_uid`, the uid that connected, as
`caller=kernel`, `link`, `console` or `agent`, the last with the uid of the agent itself; the records
of a refused uid, of the processes ended with an account and of the end of a software job have no
such field. The `actor` is still what the request claims.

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
journal carries `node=` in the records of operations, of unreadable frames, of the processes an
operation ended, of a software job that ended and of a duty that panicked. That number is the node's
own, from the file; a foreign one appears only in the `detail` of the refusal.

### Operations of the agent itself

Two built-in operations need no section of a product and no readable policy, because they are how a
node in trouble is seen at all. An argument they do not know is ignored, unlike in every other
operation, so a newer panel can tell an older node more. Neither is ever removed and no field changes
its meaning. They take no lock of the host. `host.panel.seen` comes every ten seconds or so, so an
answered one is not written to the audit journal unless it revokes the node or is the first to take
the revocation back; a refused or a failed one always is.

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
`/var/lib/keel-agent/contact.json`, mode 0600, and neither reads nor writes it where somebody else could
have put it: the rule of the directory is in "The key of the agent" of [06-host.md](06-host.md).

```json
{ "version": 1, "recordedAt": 1800000000000, "bootId": "…", "uptimeMs": 86400000, "term": 3, "revokedAt": null }
```

`{ revoked: true }` sets `revokedAt` unless it is set already, and the next `recordedAt` clears it.
The file is replaced whole, once a minute at most and at once when `revokedAt` changes; when it cannot
be written the call answers `host.error.io`, the memory has the contact all the same, and the next
call writes again. The call that lifts a revocation is recorded in the journal; when the disk refused
it, the first call that is answered is recorded instead. A file that cannot be read when the agent starts counts as no contact, with an
error in the journal.

A handler asks `AgentScope::contact()`. Its `age` is counted by the uptime from the call of
`host.panel.seen` while the server has not been restarted since, so a clock that jumps does not change
it. After a restart the clock is all there is: the `age` is what it says since `recordedAt`, too
little when the clock is behind, and nothing when it has gone back behind `recordedAt`. `connected()`
is true for a contact of this boot not older than a minute and not revoked. `is_of_this_boot()` tells
the two ages apart: a product that acts on the `age` alone, and stops or frees something for it, asks
that first, since after a restart the `age` is only what the clock of the node says. On a node there is always
an answer, an empty one before the first contact. On a server that is not a node the answer is `None`
until something there calls `host.panel.seen`.

### A policy that cannot be read

On the server of the panel the agent does not start without its policy, as before. A node starts: the
panel must be able to see what is wrong with it. It answers the two operations above and refuses every
other one with `host.error.policy` and the reason, which `policyError` carries too. The policy is
read at the start, so after mending it `keel privileged` is restarted.

### A caller that has left

A call that has to wait for its turn is dropped when its caller closes the connection, or only its
sending half: while the agent looks up what the call works on, while it waits for that, and each time it
begins again because that changed meanwhile. A call that finds what it works on free the first time has
not waited, and it is done and answered whatever its caller has closed. The handler of a dropped call
never runs, nothing is answered, and the journal has `outcome=abandoned` with what the call `awaited`.
Without this a command given up by the panel would run minutes later, after whatever the panel decided
instead. An operation that has begun is not stopped: it goes on to its end and is recorded as ever. A
request sent behind a waiting one on the same connection is kept for its turn and goes with the connection. The agent keeps no more than one line of the largest size, 1 MiB,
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

An `AgentOp` runs when somebody calls it. Three more contributions of a product live in the agent and
need no caller, which is how a node goes on looking after itself while the panel is out of reach. One
more, `AgentLeaving`, is called when an account is deleted and before one is made
([06-host.md](06-host.md#leaving-accounts)).

### AgentDuty: work by the clock

```rust
r.contribute(AgentDuty::every("vm", "vm.machine.tend", Duration::from_secs(30), tend));

fn tend(agent: &dyn AgentSelf) {
    let connected = agent.scope().contact().is_some_and(|contact| contact.connected());
    if !connected && !agent.stopping() {
        let _ = agent.call("vm.machine.look", json!({}));
    }
}
```

The agent has one thread for the duties of all products, but for those that ask for one of their own
with `.apart()`. A duty is called first when the agent starts, then every period counted from the
beginning of its last call; it is never called beside itself, nor beside another duty of the common
thread, and a call that took longer than the period is followed by the next at once, not by the ones
that were missed. The period is more than nothing and at most a year, and two duties of a product
under one name stop the agent at its start. So a slow duty delays the rest of the common thread: long
work belongs in a job, which an operation starts and the duty calls. When a duty is kept apart and
when it is not is in "Duties" of [06-host.md](06-host.md#duties).

| `AgentSelf` | What a duty gets |
|-------------|------------------|
| `scope()` | what a handler gets, `caller()` being `Agent`, `jobs()` included: a duty that watches the jobs of its product does not write a line of the audit journal at every look. A job that changes something is still started by an operation, which holds the lock of its object |
| `call(op, args)` | the operation, exactly as if it came through the socket: what the caller may do, the policy, the lock, the time limit and the audit journal are the same |
| `uptime()` | how long the server is up; it does not jump with the clock |
| `stopping()` | true when the agent is about to end |

`call` reaches the operations of the product of the duty, those whose policy class its section in
`agent.yaml` has, and the built-in reads. An operation kept for the console, a stream, a built-in
change and `host.panel.seen` are refused with `host.error.policy`. A number of an operation that the product keeps in its own journal
therefore works here as it does for the panel: the same number is done once, whoever sends it. The
audit journal has `caller=agent`, the name of the duty as `actor`, `level=service`, and one
`request_id` for everything one call of the duty did.

`scope().policy()` is the class of `agent.yaml` named like the product, `vm` for `vm`; `.policy(class)`
names another, as for an operation. A duty whose product has no section or no such class on this
host is not called, and neither is any while the policy of a node cannot be read; the journal says so
once, at the start.

A duty that panics leaves `outcome=panicked` with the message in the audit journal and is called again
after its period.

When the agent stops, `stopping()` turns true, a call that waits for its lock is given up with
`host.error.unavailable`, and no other begins; one that has begun goes on to its end. The agent waits
five seconds for the duties in progress, for all of them together, and then ends without those that
did not return, so a duty looks at `stopping()` between its steps and leaves nothing that a sudden end
would break. The callers of the socket gain nothing from that wait: their calls that wait for a lock
are given up as if the caller had left, and a connection ends when no operation is running for it.

### AgentTool: a program of the product

A product that has something to run as a temporary user (see "Jobs" in `06-host.md`) does not carry a
second binary. It names a program inside `keel`:

```rust
r.contribute(AgentTool::new("vm.carry", carry));

agent.jobs().start(
    &AgentJob::tool("copy-17", "vm.carry", limits)
        .args(["send"])
        .file("disk", disk, JobFileMode::ReadOnly)
        .socket("peer", "/run/keel-link/peer.sock"),
)?;
```

The job runs `keel agent-tool vm.carry send`, a hidden command that starts nothing of the platform: no
configuration is read and no database is opened. The program reads its arguments after its name, its
files and sockets from descriptor 3 on, in the order the job names them, and its secrets from
`CREDENTIALS_DIRECTORY`. Its exit code is the exit code of the job. A name the binary does not carry
ends with 64. A name is a lowercase letter, then lowercase letters, digits, `.`, `_` and `-`, at most
63 together; a name that is not, or one contributed twice, stops the agent at its start.

The agent takes the binary from `bin/current` when the job starts and gives systemd the path of that
version, so an update does not change a job in progress. `start` with the same id after the update is
still the same job, because what is compared is the name of the program and not its version. Without
`bin/current` the start answers `host.error.unavailable`.

`.socket(name, path)` connects the job to a listening socket it could not open itself: systemd connects
as root, and the listener sees uid 0. For many sockets of a host that is as good as being root: the
agent would take the job for the console, and a container engine or systemd does what root asks. All of
them belong to root in a directory of root, so the owner does not tell a harmless socket from one of
these, and a list of the dangerous ones would miss the next. The policy therefore names the directories
a socket may lie in, `tools.job_sockets` ([06-host.md](06-host.md#policy-agentyaml)), and by default it is
`/run/keel-link` alone. The directory of the socket has to be one of them, compared by its whole path; a
socket anywhere else, one of root's own included, is refused before the agent looks at it.

The agent opens the directory of the socket and then the socket in it, following no link in any part of
the path, looks at what it has opened and hands over the descriptor, as it does with a file. A name that
leads elsewhere a moment later changes nothing: the job talks to the socket that was looked at. For the
same reason the directories further up are not looked at. The directory and the socket belong to one
account, which is root or the one the agent admits, so the `RuntimeDirectory=` of a service that runs as
`keel` will do once the policy names it, and that of any other service will not; the directory is writable by
that account alone, and the socket has no second name. Anything else is `host.error.args`. A listener
that starts again makes another socket, and a job that is about to start may still hold the old one: its
start then fails, and it is started again.

### AgentHold: why a node is busy

```rust
r.contribute(AgentHold::new("vm", |scope| machines_of(scope)));
```

A hold answers with the reasons its product has for keeping the node as it is, one line each, or with
nothing. The agent gathers them where a node is about to be enrolled, emptied or let go. A product that
fails or panics counts as a reason, and so do a policy that cannot be read, a section in `agent.yaml`
without the class of the hold and a product without a section: nobody knows then that the node is
empty. The binary carries every product, so a node whose `agent.yaml` leaves out one that keeps
something on hosts is held by it until somebody adds the section, unless the product can answer
without one. A hold has no `jobs()` either, and `caller()` is `Agent`.

A product that finds what it keeps without its section says so with `without_section`:

```rust
r.contribute(AgentHold::new("containers", with_policy).without_section(without_policy));
```

`without_policy` gets no scope and is asked only when `agent.yaml` is read and has no section for the
product. Its failure and its panic are reasons too. A node installed without the product is then not
held by it, and one where the product left something still is.

Whoever asks says how long it waits. The products are asked at once, each on a thread of its own, and
one that has not answered by then counts as a reason too; its thread ends when the product returns. An
operation that asks waits for less than its own limit of time, so that the caller hears the reason and
not a timeout. A hold is asked without a lock, and its answer is about the moment it was given.

## A call on a node

A module sends an operation to a node with the same client as to the server of the panel:

```rust
host.node(machine.node_id)
    .on(Origin::new("vm", call.principal(), call.request_id()))
    .op::<StartArgs, Started>("vm.machine.start", &args)
    .await
```

`node(id)` puts the node into `Origin`; `Origin::at(id)` does the same by hand, and `Origin::node()`
reads it. What a function may do with a node is in [06-host.md](06-host.md), "Choosing the node".

The way of an operation and the audit are two lines of a function, `host.node(id)` and
`call.on_node(id)`. The executor cannot write the second one itself: `Origin` carries the names of the
caller and no handle of its call, and the audit event is closed before the hooks of `after_commit`,
where most operations of a change are sent. So a function names its nodes before it returns.

One executor carries every operation and picks its way by the node:

| `Origin` | The way |
|----------|---------|
| no node | the socket of the agent on this server, as before there were nodes; the link is not asked |
| a node, and `NodeLinks` answers `Local` | the same socket and the same frame, without a number: this is the server the panel runs on |
| a node, and `NodeLinks` answers `Remote` | a tunnel, and the same frame with `node` in it |
| a node, and no module provides `NodeLinks` | none: `host.error.unreachable` |

`NodeLinks` lives in the hidden `keel_sdk::system`, and the module `host` looks for it when it is attached.
The connections belong to the module `cluster`; `cluster_links` beside it does nothing but provide
`NodeLinks` from them, so that a test can put another in its place ([Nodes in a test](#nodes-in-a-test)).
`open(node, op, args, call)` answers before anything is sent, so it is the place for every reason not to
send. The first that holds is the answer:

| Reason | Answer |
|--------|--------|
| there is no such node, or it is not `active` | `host.error.unreachable` |
| the certificate of its session does not hold any more, or a later number was given to the node; the session ends at once, without waiting for its next beat | `host.error.unreachable` |
| it has no session whose first beat is recorded: such a session has not proven its number yet, and a copy may hold it | `host.error.unreachable` |
| the last beat says that the agent does not answer, or the agent has not told yet what it can do | `host.error.unreachable` |
| the node is in doubt, or a newer panel manages the cluster, and the operation is not a read ([Another version](#another-version)) | `host.error.frozen` |
| the agent has no such operation | `host.error.outdated` with `op` and `version` |
| as many tunnels are open as may be | `host.error.busy` |
| the session ends while the tunnel is opened, or another one of the node takes its place | `host.error.unreachable` |

`call` says whether the operation answers with a line or with a stream, `other` in `Remote` is the
version of the agent when it is not the version of the panel. A route is good for one operation.

The node, the certificate and the number of its session and the doubt are read from the database for
each operation, and once more when a node was decided about while the tunnel was opened. A database that
does not answer within 2 seconds stops no operation: what the last beat or the last operation read
counts, as long as this panel has decided nothing about any node since and no operation has read that
the node or its session may not be asked; otherwise the answer is `host.error.unreachable`. The
arguments may hold a password. `open` gives them to the `access` of the operation and to nothing else:
they are in no error, no line of the journal and no table, and when `access` cannot read them the answer
is `host.error.frozen` without its reason.

A request to a node is one line of at most 1 MiB, the most an agent reads. A longer one is refused with
`host.error.args` before `NodeLinks` is asked, whether the node is this server or another.

### What an error means for a repeat

The executor never sends an operation twice. When the call named a node, each of its errors has the
parameter `node`, the number that was asked for, and `outcome` tells what a caller may do:

| `outcome` | When | A caller may |
|-----------|------|--------------|
| `none` | the operation did not begin and will not. Either nothing of the request was sent: it is longer than a request may be, `NodeLinks` gave no tunnel (`host.error.unreachable`, `host.error.busy`, `host.error.outdated`, `host.error.frozen`), the tunnel or the socket took no byte, or the limit passed before that. Or the agent had the request and refused it before the handler: `host.error.busy`, and `host.error.outdated` of an agent of another version | send it again, now or later |
| `unknown` | at least a byte was sent and no answer that can be read came: `host.error.unreachable`, `host.error.timeout`, `host.error.frame`; the agent itself answered `host.error.timeout`, so the operation goes on without its caller | repeat a read; repeat a change only under the same number of the operation, which the node remembers |
| absent | the agent answered, with the key of its refusal or of what went wrong | go by the key; this answer is final |

`host.error.busy` is therefore a promise. The agent and an operation of a product answer it only when
nothing has been changed yet: a lock is taken, a limit is reached, another job runs. Whoever gets it sends
the same request again without asking what is left of the first one. An operation that has changed
something already and cannot go on answers a key of its own.

An answer without its line break is a connection that ended, however whole it looks, and never an
empty answer. A request that was cut is unknown too: the agent may have got all of it but the line
break. A node that is the server of the panel tells the same `outcome`, so a caller has one rule for
both. The wrappers of the client that read a failure out of an answer, a service that was not
reloaded and a job of the software that failed, add `node` to it as well and no `outcome`: that
answer is final. `follow_software` asks a node for the progress of a job again when it is
`host.error.busy`, for as long as when it is unreachable, because the job goes on. A call that named
no node has neither parameter: its errors are what they were before there were nodes. Only the
executor writes `outcome` and `node`; what a node says about them is not read, and a node that
answers with a key only the panel uses, such as `host.error.frozen`, gets `unknown`.

`node` and `detail` are for an administrator. A client knows nothing of nodes, so a function open to
clients puts an error of its own in the place of one of the executor.

`timeout_seconds` of the section `host`, 60 by default, is one limit for all of it: the way to the
node, the request, the turn of a long answer and the answer. The operations that are waited for longer
on the server of the panel, the copies of databases and what is asked for with `Host::long_op`
([06-host.md](06-host.md#keel-host--the-client-side)), are waited for as long on a node; only the way
to it still has the common limit. Neither limit measures the life of a stream.

A call that is dropped, because its task was cancelled, its caller gave up or the panel drains, drops
its tunnel. The node closes the socket of its agent, and the agent takes that for a caller that has
left: an operation that still waits for its lock is never begun, and one that has begun is not
interrupted and goes on to its end ([A caller that has left](#a-caller-that-has-left)). Before the
answer the executor never closes its sending half alone, because the agent would take that for the
same.

### Another version

During an update the panel and the agent of a node are of different versions. When `other` names one
and the agent answers `host.error.unknown_op`, `host.error.args` or `host.error.frame`, the call fails
with `host.error.outdated`, code `unavailable`, with `op` and `version` beside `node`. The agent gives
all three before the handler runs, so nothing was done, and the operation can wait for the update of
the node instead of failing for good. For the same reason a handler that answers `host.error.args`
itself does so before it changes anything. Between equal versions the three stay what they are, a
mistake in the call.

`host.error.frozen`, code `unavailable`, is the answer for a node in doubt ([Doubt](#doubt)), and for every
remote node of a panel that a newer one has replaced: only an operation contributed as an `AgentOp` whose
`access` is a read, and which is not a stream, is sent there.

### What is taken from a node

A node may be taken over, so its answer is read with limits:

| What | Limit | Past it |
|------|-------|---------|
| the answer of an operation | 4 MiB, one line | `host.error.frame`, `unknown` |
| the answer that opens a stream | 64 KiB, one line | `host.error.frame`, `unknown` |
| the key of an error | 1 to 128 of `a-z`, `0-9`, `_` and `.` | `host.error.frame`, `unknown` |
| the `detail` of an error | 4 KiB | cut to 4 KiB, with `…` at its end |

An agent does not shorten a `detail`: it may be all that a tool wrote to its standard error. So a long
one is no fault of the node, and the refusal keeps its key and stays final. The key and the `detail` of
a job of the software that failed on a node are held to the same limits.

Reading stops at the limit. An answer longer than 64 KiB waits for its turn after its first 64 KiB:
of one node one such answer at a time is read and parsed, because a parsed answer takes many times its
length in memory. Other nodes and short answers do not wait for it.

A stream begins right behind the line break of the answer, and the bytes that came together with the
line belong to it. The end of a stream does not tell a finished transfer from a broken one: whoever
sends data of a known length compares the length itself.

### Nodes in a test

`keel_testkit::FakeNodes` provides `NodeLinks` without a network, over real agents:

```rust
let nodes = FakeNodes::new();
let [first, second, third] = [FIRST_POLICY, SECOND_POLICY, THIRD_POLICY].map(|policy| {
    let node = Id::generate();
    nodes.agent(node, policy);
    node
});
let harness = Harness::new()
    .module(&keel_host::MODULE)
    .module(&PROBE)
    .agent(PANEL_POLICY)
    .nodes(&nodes)
    .boot()
    .await;
let socket = nodes.unplug(second).expect("the node was there");
nodes.cut_after(third, 100);
nodes.plug(second, socket);
```

A boot starts one real agent for every `agent(node, policy)` whose agent does not run yet, with the
operations of the composition and a policy and directories of its own, as the agent of that node; the
agent of `Harness::agent` stays the one of the server of the panel. `FakeNodes` is a handle: its clones
are the same nodes, and it goes on steering them while the harness runs.

A harness with `nodes(…)` leaves the module `cluster_links` out, so a composition with the module `cluster`
has these nodes in the place of the connected ones. `cluster` itself stays and knows nothing of them.

The nodes belong to `FakeNodes` and not to the harness, so they outlive the panel. A second harness
that is given the same `FakeNodes` finds them as they were: the same agents with the operations of the
composition that started them, the same directories, and a node that was pulled out is still out.
A node named between the two boots is started by the second one.

```rust
let (instance, key) = (harness.instance(), harness.key().clone());
let database = harness.stop().await;
let harness = Harness::new()
    .instance(instance)
    .key(key)
    .database(database)
    .module(&keel_host::MODULE)
    .module(&PROBE)
    .agent(PANEL_POLICY)
    .nodes(&nodes)
    .boot()
    .await;
```

The agents stop and their directories are deleted when the last owner is gone: every clone of
`FakeNodes`, and every harness and executor that has one. They run on the runtime of the test that
booted them and end with it.

A tunnel behaves as one of the link does ([Tunnels](#tunnels)). Its reader gets a clean end only when the
agent or the product ended its side; after `unplug`, `cut_after` or any other break it gets what had
arrived and then an error. A product that ended its output still gets what the panel sends, and the
same ten seconds end what nobody goes on with. The tunnels are not counted: `busy` stands for a node
that has no place left.

| Method | What it does |
|--------|--------------|
| `agent(node, policy)` | the next boot starts an agent with this policy on the node; one that runs stays, and another policy for it is a panic |
| `plug(node, socket)` | the node is reached at this socket: any agent, one a test has written too |
| `unplug(node)` | pulls the node out, breaks its open tunnels and answers its socket, for `plug` later |
| `local(node)` | the node is the server of the panel |
| `cut_after(node, bytes)` | every later tunnel breaks after so many bytes, both directions counted together; `None` ends that |
| `version(node, version)` | the agent of the node is of another version than the panel; `None` is the same version |
| `doubt(node, true)` | the node is in doubt until `doubt(node, false)` |
| `busy(node, true)` | the node gives no tunnel, `host.error.busy` before anything is sent, until `busy(node, false)` |

`crates/host/tests/nodes.rs` is an example with three nodes.

## The registry

The panel keeps its nodes in the system module `cluster` (`crates/system/src/cluster`). A binary carries
it behind the feature `cluster` of `keel-bin`: a build with the default features has it, the published
ones are built without it until a node can connect. An installation that has the module and no nodes gets
no port, no menu entry and no certificate authority from it before the first node is invited, and one row
in the database, the state. A restore leaves its mark there all the same: the time of
it is what stops the unfinished work of a product, and a single server has such work too. Products
reach the registry through `keel_system::cluster::api` alone.

```yaml
cluster:
  listen: "[::]:1501"
  address: panel.example.com:1501
```

`listen` is where the panel waits for its nodes, `address` the name and the port under which they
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

**The port** is open only while somebody may call. That is any node but the panel's own server that was
not removed, with a certificate or an open request in the database or without: the database may be an
older copy that lacks both, and a node it does not recognise has to reach the administrator
([below](#a-certificate-the-database-does-not-know)). And it is a removed node with a certificate of the
present authority that has not run out, because that node has to hear that it is revoked. The panel
looks at this after every change of a node and once a minute. When the authority is replaced, the port
is closed, which ends the sessions of all the former certificates, and opened with the new one. A port
that cannot be opened stops nothing else: the critical problem `cluster.listen` names the address and
the error, and the panel tries again every 5 seconds.

**An invitation** lets one server in. `cluster.node.invite` takes a name for a new node or the number of
a known one and answers a key and a command. The key, `NODE-` and 16 symbols, works once and for 30
minutes. That answer alone shows the key and the command; the database keeps the SHA-256 of the key, and
the stored copies of the answer keep `***`. The command installs the node and names the panel and the
fingerprint of its authority, not the key, which the new server asks for. Without an address, or with a
port above 65535, nothing is made and the answer is `cluster.error.address`.

`products` says which products the command installs on the node. A product is taken when it is enabled on
the panel and says itself, with the contribution `NodeProduct`, that it has work to do on another server
([05-modules.md](05-modules.md), "cluster"). Any other is refused at the field with
`cluster.node.error.product`, and what goes into the command is the panel's own spelling, in its own
order, never the text that was sent. The request keeps the composition, and an invitation of a known node
without `products` repeats that of its last request. One of these that is no longer enabled or no longer
says so is refused in the same way, so a node never comes back with fewer products unnoticed. A new node
without `products` gets every product that would be taken. When there is none, the composition is empty and
the command has no `--product`. An empty composition is not a choice to repeat: a known node that has one
gets, like a new one, every product that would be taken by then.

What the server sends in answer goes through one function, `apply`, called in a transaction. It reads
the key without a lock, so a stranger who guesses keys holds nothing up, and then decides under the
locks of the state, of the node and of the request:

| Refusal | When |
|---------|------|
| `key` | nobody was given this key |
| `used` | another public key was shown with it before |
| `expired` | the 30 minutes are over |
| `rejected` | an administrator refused the server, revoked the node or replaced the authority; the node was removed; it was invited again, or the database restored, before the server was approved; the certificate of an approved server was replaced or ran out, or its authority is lost; or a newer panel manages the cluster |
| `instance` | the server belonged to a node of another installation |
| `node` | the server says it was another node than the one invited |
| `clock` | its clock and the panel's are more than 60 seconds apart, whatever number it sent |

A refusal changes nothing, so a server with a wrong clock does not spend the key. The first server that
passes binds the key to its public key, and its node becomes `pending`. The same key with the same public
key goes on where it stopped: it waits, or it gets the certificate that was issued meanwhile, even when
the 30 minutes are over. That makes a cut connection harmless; the certificate is of no use to anyone
without the private key.

A request that was approved goes on giving out that certificate after the database was restored and after
the node was invited again. This is no new power. The certificate was issued by the approval, the server
may have had it since, and it fits only the private key the administrator approved; refusing it here
would take nothing away from a server that holds it. Nothing is issued or prolonged either: the answer is
the stored certificate or `rejected`. After a restore the node is in doubt whichever way its certificate
came to it, and an administrator confirms it. What ends the certificate ends the answer too: revoking the
node, approving another server for it, replacing the authority.

`standing` answers the same question for a server that is waiting on an open connection, changes nothing
and does not look at the clock again. What a server says of itself, its name and its system, is shown to
the administrator, so it is cut to 128 symbols of printable ASCII, and any other symbol becomes `?`.

A known node may come back as a server that names no node at all: one that was installed anew has nothing
left to name it with. It is let in like any other, and `keep` in the open request tells the administrator
whether the server named this node.

An administrator then compares the fingerprint of the public key with the one on the screen of the
server. `cluster.node.approve` takes the fingerprint that was looked at, not only the number of the node:
when another server has taken the place of the first in the meantime, the answer is a conflict and nobody
gets a certificate. A node that is invited again stays `active` until the new server is approved, so
an invitation alone never takes a working node away. A `pending` node whose server was not approved within
the 30 minutes is shown as `invited` again, unless it was approved before.

`waits` tells, in the list and in the card alike, that a server has shown the key and an administrator has
to decide. It is present and true only then. The state alone does not tell it: a node that was invited again
stays `active` or `revoked` while its new server waits. `cluster.node.reject` closes only an open request:
when there is none, or its 30 minutes are over, it answers `cluster.node.error.request` and sends no event.

A node has one open request at most. Inviting it again, refusing the server, revoking the node,
replacing the authority and restoring the database close it, and a closed request can never be approved:
a server that was waiting while its node was revoked would otherwise bring the node back with the key it
was revoked for. Closing a request also ends its 30 minutes at that moment, which is how a refused
request is told from an approved one: an approved one ends later than it was decided.

| Function | What it does |
|----------|--------------|
| `cluster.node.list`, `cluster.node.get` | the nodes that were not removed; one of them with its open request and with what the products keep there |
| `cluster.node.invite { name, products? }` or `{ id, products? }` | a key and a command, for a new node or for the return of a known one |
| `cluster.node.approve { id, fingerprint }` | issues the certificate, ends the older ones and lifts the doubt |
| `cluster.node.reject { id }` | closes the request; a node that was never approved is `invited` again |
| `cluster.node.revoke { id, name }` | ends every certificate; the name of the node has to be typed |
| `cluster.node.remove { id, name }` | takes the node out of the list for good, see below; the name has to be typed |
| `cluster.node.confirm { id }` | lifts the doubt of a restore, never that of a copy |
| `cluster.node.rename { id, name }` | the panel's own server can be renamed too |
| `cluster.authority.replace { name }` | makes a new authority; every certificate and every request of the former one ends, and every node has to be invited again |
| `cluster.take_over { name }` | makes this panel the one that manages the cluster again, see below |

All of them are for administrators. The last two concern the whole installation, and what has to be typed
is the host in `cluster.address`: it is the name under which the nodes know this panel. Each function that
changes something counts it and sends an event after the commit, `cluster.node.approved` for example. The
audit names the node of a call that concerns one node; the last two name none.

**Removing a node.** `cluster.node.remove` revokes the node and marks its row as removed, in one
transaction. The panel closes its session after the commit, without waiting for the next beat, and when the
node calls again it hears `revoked`. The server is told nothing else and keeps what runs there. The panel's
own server cannot be removed. The row stays, so the number is never given out again and a certificate of
that node leads nowhere; the name is free at once.

Before that, every contribution `NodeHold` says what its product keeps on the node. One thing that `blocks`
stops the removal with `cluster.node.error.held`, whose parameter `held` lists what blocks. The question is
asked under the lock of the node, so work that has just been placed there is seen. A product that answers
with an error, or not within 3 seconds, counts as one that blocks, under the key `cluster.node.held.unknown` and without a count:
nobody knows then that the node is empty. `cluster.node.get` answers the same list as `held`, the things that
do not block included, so an administrator sees the warnings before typing the name. Revoking asks no
product and is never refused for what a node holds: taking the access away must always work.

`products` of a node, in the list and in the card, are the products its last approved request was to install.
A node that was never approved over a request and the panel's own server have none, and an invitation changes
the answer only when its server is approved. A node takes new work of a product when it is `active`, without
a doubt, in the mode `active`, and has the product among them.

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

`link` of a node is what `cluster_link` keeps of its connection, and nothing for a node that has never been
greeted. Two of its fields are not from the table: `connected` is true for a session of this process whose
first beat is recorded, the same that takes operations, and `agent_up` is the word of its last beat.

**Coming and going.** `cluster.node.online` and `cluster.node.unreachable` carry the `id` of the node and are
sent when `connected` changes. The internal function `cluster.node.told` writes what was said last beside the
link and sends the event in the same transaction, so nothing is said twice, over a restart of the panel
either. A new session that takes the place of one of the same node before anybody looked is no change, and
for a minute after its start the panel tells of nobody as unreachable, because the nodes are on their way
back.

**Problems.** The source `cluster.nodes` looks at every remote node that was approved, was not revoked and
was not removed:

| Problem | When | Severity |
|---------|------|----------|
| `cluster.node.unreachable` | not connected for a minute, and not in `maintenance`; an end of the maintenance in `mode_until` ends the silence too | critical |
| `cluster.node.copied` | in doubt as `copied` | critical |
| `cluster.node.restored` | in doubt as `restored` | warning |
| `cluster.node.clock` | connected, and its clock is more than 30 seconds away from the panel's | warning |
| `cluster.agent.policy` | connected, and its agent could not read its policy | critical |

The subject is the node. When two nodes or more are silent and they are at least half of all, it is more
likely the network or the panel than each of them, so there is one `cluster.node.unreachable` with the
subject `cluster` and their names, the first 20.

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
- closes every open request, and a `pending` node is again what it was, `invited` or `active`: the copy may
  hold a request that was refused after it was made;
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
node it meets that it was replaced. Without `replaced_by` the function answers a conflict.

Such a panel lets nobody in, since the newer one would not know the certificate it issued. Inviting a node,
approving a server and replacing the authority answer the conflict `cluster.error.replaced` before anything
else is looked at, the address and the typed name included. A server that
shows a key, and one that is waiting already, is refused as `rejected` rather than left to wait for an
approval that cannot come; one that was approved before does not get its certificate there any more either.
Taking access away always works, so a server can still be refused and a node revoked, and nodes can be
renamed, confirmed and read.

### A certificate the database does not know

A database may be older than a certificate it stands for: the node was approved, or its certificate
renewed, after the copy was made. Such a certificate passes the handshake, because the authority is the
same, and its row is missing. The panel does not let the node in on the strength of the handshake alone,
since the lost part of the database may have held a revocation too. It asks the administrator instead:

- a node the database knows becomes `pending`, and a number it does not know gets a row of its own, named by
  the number until somebody renames it;
- the open request carries the public key of the certificate, what the node said of its server, and `keep`,
  because the authority itself vouches for the number. It has no key of an invitation;
- the node hears `waiting` and calls again every minute. Every call makes the 30 minutes of the request start
  over, and approving it lists the key the node has already, so the next call is let in.

| Who shows a certificate without a row | Answer | Request |
|---------------------------------------|--------|---------|
| a node that was revoked or removed | `revoked` | none |
| anybody, when the certificate is of a former authority or has run out | `unknown` | none |
| a node with a proof of a higher term, or any node of a panel that was replaced | `panel` | none: the newer panel issued it |
| a node whose other session answers | `copied`, and the node is in doubt | none |
| a server an administrator has rejected | `unknown` | none, or it would be there again a minute later |
| a node with an open invitation | `waiting` | none; the invitation stays as it is |
| any other | `waiting` | its own; of two such certificates of one node the last one shown |

Rejecting the request, inviting the node again and revoking it end the request, and a node that was approved
before is `active` again in the first two cases. There is one more way back. A node in the middle of a renewal has two
certificates, and the database may lack only the newer: it hears `waiting`, shows the former one and is let
in, `pending` or not. The first beat of that session withdraws the request and makes the node `active`,
because the machine that asked is the one that is here. A request an administrator has decided, and one with
the key of an invitation, are never withdrawn.

What the source writes into the archive is the term, for people to read: the hook does not depend on
it, since a damaged file must not keep the nodes from the doubt. On a database this binary has not
migrated yet it writes no term, and the backup is taken.

A transaction that locks more than one of these takes them in this order: `cluster_state`, the
authority, the node, its request, its certificates, its link. The request is found by its key or its
number without a lock, and is read again under its own lock once the node is held. Whoever may write
`cluster_state` later in the transaction locks it for the write at once: two transactions that both hold
it shared would wait for each other. A greeting holds the state and the authority shared, so greetings do
not wait for each other, then the node and its link, or the node and its request when the certificate is not
known. When what the node shows has to change the state, the greeting gives up all of it, begins again
with the state locked for the write and decides anew. A beat locks the link alone, the first one of a
session the certificate before it, and when there is a request to withdraw, the node and the request before
that. The end of a session locks the link.

## Doubt

A node in doubt keeps its session and can be read, but nothing new is placed on it: `usable` refuses it.
There are two doubts, and they differ in who can lift them:

| Doubt | What the panel knows | What lifts it |
|-------|----------------------|---------------|
| `copied` | two machines hold the certificate of one node, and nothing tells which of them is the right one | only a new enrolment, which gives one of them a certificate the other does not have; `cluster.node.confirm` answers `cluster.node.error.copied` |
| `restored` | the database is an older copy and may not know that the node was removed or revoked | `cluster.node.confirm`, or a new enrolment |

`copied` takes the place of `restored`, never the other way round.

**Three signs give a copy away**, each of them alone:

1. *It shows a certificate that was replaced.* The node that replaced it has the new one. The caller is
   refused as `superseded`.
2. *The number of its last session is behind.* The panel has seen a beat of a later number, so a machine
   that shows an earlier one is not the one that sent the beat. A number without its proof counts the same.
   The caller is refused as `copied`.
3. *The other one answers.* A node calls while it has a session. When the start of the service it names is
   the one of that session, it is the same service, and the old session is closed. Otherwise the panel
   sends an `ask` over the old session and waits for 5 seconds: an answer means that both are there, and the
   caller is refused as `copied`; silence means that the old connection is dead, and it is closed. An answer
   is good for 5 seconds, so callers with a copied disk cannot keep the original busy with questions. The
   panel does not ask whether the server has started again, since a copy could say the same.

A session without a beat yet proves nothing by its silence, because the node may still be writing the
number to a slow disk. Such a session is not asked; the number and its proof decide, and the session
is closed when the new one opens. A session whose own certificate has ended is not asked either.

**A limit of the doubt.** A former certificate can still put a node that was enrolled again in doubt. It
lets nobody in and gets no operation, and such a doubt is lifted like any other.

**What a number means.** The greeting reads the term, the last number given and the last one proven under
one lock, decides and writes the new number in the same transaction, so nothing the panel answers is
older than what it has stored:

| What the node shows | Decision |
|---------------------|----------|
| no number, and none was ever proven | the next number |
| no number, although one was proven | `copied` |
| a number without a proof, or with one of another node, number or authority | `copied`; the number is used for nothing |
| a proof of a higher term | the panel is replaced: `replaced_by` keeps the highest such term, the node is refused as `panel` |
| the present term and a number above the last one given | the database is an older copy: the term rises, every remote node is `restored`, and the numbers go on from the one shown |
| a lower term and a number above the last one given | only this node is `restored`; the term stays, and the numbers go on from the one shown |
| a number below the last one proven | `copied` |
| any other | the next number |

A panel that is replaced already does not read the fifth row as a restore. That would raise its term above
the one of the newer panel and take the cluster over with nobody asked, so it refuses the node as `panel`
and changes nothing.

**When it is written.** The number is in the database before the node hears of it, on the disk of the node
before its first beat, and proven by that beat. A connection that breaks at any of these moments leaves the
node with a number that is not below the proven one, so an honest node is never in doubt over it. A beat
belongs to its session: one that comes late from a former session changes nothing of the new one.

## The node service

`keel-link.service` runs `keel link` as the user `keel` and holds the link from the side of the node. It
has no rights of root: what a panel asks for goes through `agent.sock`, and the agent decides. Started by
root, the command refuses. The service needs three things and reads each of them once, at its start:

| What | From |
|------|------|
| `node.yaml` | the copy systemd hands over with `LoadCredential=`, in `$CREDENTIALS_DIRECTORY`; the file itself stays root's |
| `identity.json` | `/var/lib/keel-link`, mode 0700, where nobody but `keel` looks |
| the socket of the agent | `/run/keel/agent.sock`; the service starts without it and asks again |

**The identity.** `identity.json` is written by the enrolment and then by the service:

```json
{ "version": 1, "instance": "01J…", "node": "01J…", "term": 3, "session": 17, "proof": "3.…",
  "root": "-----BEGIN CERTIFICATE…", "current": { "key": "…", "certificate": "…" }, "next": null }
```

`next` is `{ key, certificate }` during a renewal, with `certificate` empty until the panel has issued it.
The numbers `instance` and `node` are in capitals. The file has the mode 0600 and the owner of its
directory; one that others may read, a symbolic link and one of another version are refused, and a field
this version does not know is skipped. The message of a refusal names the line and the column and never the
text. It is replaced whole: a new file is written and synced, renamed over the old one, and the directory is
synced. When the new identity has a root with another key, or another node, the number of the session and its
proof start from nothing, because they belong to the authority and to the node that got them.

A node that is enrolled again has two writers, so each of them holds a lock on the directory while it
writes. The service also compares the file with what it last read or wrote. When they differ, an enrolment
has replaced the identity, and the service saves nothing: the number of a session of the former identity
must not land in the new one. The session ends without a beat, and the enrolment starts the service again,
which reads the new file. The service is not stopped for the enrolment, so an enrolment that is cut off
does not leave the node without its link.

The service does not start when the fingerprint of `root` is not the `ca` of `node.yaml`, when the numbers of
the two files differ, or when a certificate does not fit its key, its node or the root. So a changed `ca`
stops the link rather than being passed over, and whoever took over the account `keel` cannot lead the node
to another authority without root.

**The state.** `state.json` beside it says what became of the link, for `keel agent status`:

```json
{ "version": 1, "connected": false, "since": 1800000000000, "reason": "the panel revoked this node" }
```

`since` is in milliseconds and stays while `connected` does, across a restart of the service too. The reason
is one of a start that failed, a break or a refusal; the stop of the service does not take the place of a
refusal. The file is written only when something in it changes.

**The agent.** The service asks `host.node.facts` and passes on `host.panel.seen` with the number of the node.
Any answer counts as an agent that is there, `host.error.io` among them. A revocation is told until the agent
has answered, for up to 5 seconds, and again after the next refusal. What the agent did wrong is in the
journal once and not every ten seconds; keys and proofs are in neither the journal nor the output.

**A new certificate that has to wait.** When the panel answers `waiting` to the new certificate, the service
shows the former one at once. If that is recorded, the new one is forgotten, off the thread that keeps the
beats, as every write of the identity. If the former one is to wait as
well, the service stays with it: each certificate shown would otherwise replace the request of the other, and
the administrator would approve one that is gone. After any other refusal the service pauses as after every
refusal and returns to the new one.

**The unit.** systemd hears that the service is ready once the files are read, not when the panel answers: a
panel that is switched off is no reason to start the node again. It is restarted after 2 seconds however often
it ends, `keel-privileged.service` too (`StartLimitIntervalSec=0`), since a unit systemd has given up on cuts
the node off. `StateDirectory=` and `RuntimeDirectory=` are `keel-link` with the modes 0700 and 0711, and the
rest of the limits are those of `keel.service`, without its capability. The unit is enabled by the enrolment,
and on the server of a panel it stays off.

## Renewal

Written with its step.

## Checks of a server

One table answers whether a server does for a node, before Keel is on it and at every step after:

```
keel agent check --stage <bare|ready|start|empty|running> [--product <id>]... [--json]
```

It prints a line for each check, as `keel doctor` does, and exits 1 when one of them is `fail`. It
changes nothing, takes no lock, needs neither the agent nor the panel nor a database, and is not kept
for root: what the caller may not read is a `fail` with the reason. Nothing it prints is secret: of
the identity of the node it tells the path, the owner and the mode, and of `agent.yaml` what is wrong
with it.

| Stage | When it is asked | Checks of Keel |
|-------|------------------|----------------|
| `bare` | before anything is installed; no file of Keel and no account `keel` is needed | `system`, `arch`, `container`, `systemd`, `clock`, `space` |
| `ready` | the programs of the products are installed, Keel is not | the same |
| `start` | a new version is about to become the running one, asked of its own binary | `versions`, `policy`, `identity`, `link` |
| `empty` | the node is about to be let go | `holds` |
| `running` | Keel works on the server | all of the table below but `holds` |

| Check | `fail` | `warn` |
|-------|--------|--------|
| `system` | not Debian 13 | |
| `arch` | not x86_64 | the same, when `release_key` of `node.yaml` names the key of a rehearsal channel |
| `container` | the server is a container | it cannot be told |
| `systemd` | systemd is not the init | |
| `clock` | | not synchronized, or it cannot be told |
| `policy` | `agent.yaml` is absent or not read, or the operations of the products do not make a catalogue. An `agent.yaml` that is not valid is told by its path, the line, the column and the names the schema has for the field, never by a key or a value of the file | |
| `identity` | `/var/lib/keel-link/identity.json` is absent on an enrolled node, is not a regular file of `keel` alone with the mode 0600, or is not JSON of the version 1 | |
| `link` | `node.yaml` or what the service of the link wrote cannot be read; the panel revoked the node | not enrolled yet, not connected, or not recorded by the panel for 3 minutes. The stage `start` only reads `node.yaml` |
| `versions` | no version is `current` | another one is `current` than this binary, an update is on trial, the version is held, or the file that would say so cannot be read. The stage `start` only names the version of the binary |
| `units` | `keel-privileged.service` is absent, not enabled or not active; on an enrolled node the same of `keel-link.service` | systemd cannot be asked |
| `space` | less than 100 MiB free under `/`, `/var/lib` or `/opt` | less than 1 GiB |
| `jobs` | the records of jobs cannot be read | a job has neither a service nor an end; it is lost |
| `panel` | the name in `node.yaml` is not found, no address of it answers, or the one that does shows another authority or installation; the outcome of every address tried is named, the strangers first | it answers, and the server is not enrolled yet and not invited either |
| `holds` | a product keeps something here, or cannot tell ([AgentHold](#agenthold-why-a-node-is-busy)); it has 10 seconds | |

A panel agrees to `keel-enrol/1` only while somebody is invited, so at any other time `panel` proves
that the port answers and not whose it is, and says so. An enrolled node compares the authority in
every session of its link. A server that is not a node is `ok` in `identity`, `link` and `panel`.
At the stage `bare` there is no panel to look for yet: `keel agent enroll` checks its address.

**Which products are asked.** `--product` names one and may be repeated; an id the binary does not
carry is an error of usage that lists the known ones.

| | `agent.yaml` is read | there is no `agent.yaml` |
|-|----------------------|--------------------------|
| without `--product` | the products it grants the class of their checks; the row `checks` of another says that it is left out | none; a row `checks` of Keel says so at `bare` and `ready`, and `policy` or `holds` is a `fail` at the other stages |
| `--product` at `bare` and `ready` | the named ones alone, without a scope where the class is not granted yet | the named ones alone, without a scope |
| `--product` at `start`, `empty` and `running` | the named ones alone; one without its class is a `fail` | a `fail` for each of them |

With an `agent.yaml` that cannot be read nobody knows whose sections it has, so every product, or every
named one, is asked without a scope. The same goes for `bare` and `ready` where an `agent.yaml` was
left behind and there is no account `keel`. A named product that has no checks says so in its row `checks`.

The `agent.yaml` of a panel has the sections of products nobody turned on. So without `--product`, at
`start` and `running` on a server without a `node.yaml`, the command has `/opt/keel/bin/current ctl
keel.product.list` tell which products are enabled, for 4 seconds at most, and leaves out one that is not:
its row `checks` says so. When the service does not answer, every product with its class is asked. A
product of a node is on as soon as `agent.yaml` grants its class.

`holds` is about the whole node: it asks every product whatever `--product` names, or a node would
pass for empty while another product still keeps something on it.

`--json` prints `{ stage, version, at, checks }`, and a check is `{ product, id, status, params, detail }`;
`product` is `null` for a check of Keel itself. `detail` is English and for the console. The panel
translates `<module>.node.check.<id>` with `params`.

On a host with a `node.yaml` beside the configuration, `keel doctor` runs the stage `running` in the
place of the checks of a panel, with the output and the exit codes it has there.

### AgentChecks: what a product asks of a server

```rust
r.contribute(AgentChecks::new("vm", |context| match context.stage() {
    CheckStage::Bare => vec![kvm()],
    CheckStage::Running => vec![kvm(), storage(context.scope(), context.deadline())],
    _ => Vec::new(),
}));
```

A check is `AgentCheck::ok`, `warn` or `fail` with an id, a text and any number of `param`. The product
hears the stage and answers nothing where it has nothing to ask. `AgentCheck` has a schema, so an
operation of the product may answer with the same list.

Everything a check hears comes in `CheckContext`, which may get more methods later: `stage()`, `scope()`
and `deadline()`, what is left of the time all products share. A test of a product makes one with
`CheckContext::new(stage, deadline)` and `.scoped(&scope)`.

`scope()` is there when `agent.yaml` is read and grants the class of the product, or the one
`.policy(class)` names; otherwise it is `None`. It has the policy of that class, and `contact()` as the
files have it. It has no `jobs()` and no key of the agent, because the check runs in the process of the
command and not in the agent.

The code of a product may fail, so it is asked on a thread of its own, all products at once:

- all of them together have 10 seconds, 5 at the stage `start`, so the whole check of a new version
  takes less than 10. One that has not answered by then, or panics, is a `fail` with the id `checks`
  and the reason, and the rows of the others are there. Its thread ends with the process;
- an id is cut to 64 characters and a text to 512. `params` over 4 KiB of JSON are left out;
- the first 64 checks of a product are shown, and a `fail` with the id `checks` says how many there were.

### What KeelVM asks

The rows come from the same facts and the same `agent.yaml` as `vm.host.probe`
([the class `vm`](06-host.md#the-class-vm)), and nothing is asked at the stage `empty`: what holds a node
is an [AgentHold](#agenthold-why-a-node-is-busy).

| Check | Stages | `fail` | `warn` |
|-------|--------|--------|--------|
| `prepared` | `start`, `running` | | the section names neither a storage nor a bridge, as the shipped one: nobody prepared the server for machines. It is the only row, and libvirt is not asked |
| `kvm` | `bare`, `ready`, `start`, `running` | there is no `/dev/kvm` | the same at `start` |
| `libvirt` | `ready`, `start`, `running` | it does not answer on the socket of the policy, or is older than 12.8.0 | the same at `start` |
| `isolation` | `running` | libvirt keeps the machines apart with neither AppArmor nor SELinux, or does not say | |
| `storages` | `running` | the policy names none; one of them is not there, is open to the writes of others, is not mounted or not [prepared](06-host.md#the-storage-and-the-disks), does not clone files, or does not answer in time | a clone of 4 KiB takes over a second, or cannot be tried |
| `bridges` | `running` | the policy names none; one of them is not there, or is to carry VLANs and does not filter them or begins its ports in another VLAN than 1 or 0 | |
| `hold` | `running` | | an upgrade of the system would take the packages of libvirt and QEMU along, or dpkg does not say |
| `access` | `running` | | the group `libvirt` of `/etc/group` has a member besides root, or is the first group of an account: whoever is in it reaches the socket of libvirt and has the rights of root; or the files are not read |
| `policy` | `ready`, `start`, `running` | the section of `vm` breaks a rule; it stands in the place of every row but `kvm` | |

At `start` neither a lost `/dev/kvm` nor a silent libvirt is a `fail`: the update of Keel and of the other
products would wait for the machines, and the machines gain nothing by it. Without an `agent.yaml` that can
be read, `start` and `running` have the row `kvm` alone.

A volume that is not mounted leaves an empty directory without the mark, so `storages` is a `fail` and not
an empty storage. libvirt is asked for its versions and for the isolation on two threads, and each storage is
looked at on one of its own; all of them are given up on half a second before the time of the products is
over, so what hangs is named in its own row and the other rows are there. The storages and the bridges are
named in the param `names`, the versions in `libvirt` and `qemu`.

### How a server is prepared for machines

```
keel vm setup [--check [--json]] [--source]
              [--storage <name>=<directory>]... [--bridge <name>[:untagged][:<VLANs>]]...
```

Root runs it on Debian 13, as often as he likes: what is as it should be is not touched, and a run that was
cut off is finished by the next one. It is a [setup of a product](09-operations.md#setups-of-products) with
flags of its own. `--source` adds the source of the packages and ends, for a caller that installs them
itself. A name and a value from the command line obey the rules of [the class `vm`](06-host.md#the-class-vm)
before anything else happens.

| Step | What it does | What it leaves alone |
|------|--------------|----------------------|
| source | writes `/etc/apt/sources.list.d/keel-vm.sources` with `trixie-backports`, signed by the keyring of Debian, and a pin in `/etc/apt/preferences.d/keel-vm` for the packages of libvirt, QEMU and SeaBIOS, the one QEMU needs from there | the source, when the server has that suite already; every other package stays with the stable release. When `apt-get update` fails, or with `--source` apt cannot read its sources, both files are taken away again |
| packages | installs libvirt with its QEMU driver and its clients, QEMU for x86, `qemu-utils`, `ovmf`, `apparmor`, `nftables`, `xfsprogs` and `openssh-client`, without what they recommend, so libvirt gets no network of its own; restarts `libvirtd` once after it was installed | a libvirt that is there is not upgraded; it is told by `libvirt-daemon` or `libvirt-daemon-driver-qemu` |
| services | turns `libvirt-guests` off, closes the sockets libvirt has for the network and restarts `libvirtd` when one was open, which leaves the machines running, takes the autostart of libvirt off the machines of KeelVM, holds the packages of libvirt and QEMU but `qemu-guest-agent` and `qemu-user`, which run no machine here | all of it, when libvirt keeps a machine the agent has no record of |
| guests | writes `keel-vm-guests.service` and turns it on, which [asks the guests to shut down](06-host.md#when-the-node-goes-down) when the server goes down, with a drop-in that keeps the volumes of the storages mounted until then | the machines of others |
| storages | gives the directory to root with the mode 0711 and [prepares](06-host.md#the-storage-and-the-disks) it | a volume is neither made nor formatted; one that holds files of others is refused |
| policy | adds the storages and the bridges to the section `vm` of `agent.yaml`, every other byte as it was, keeps the file as it was before the first change as `agent.yaml.before-vm` and restarts the agent | a name that is described already |

Without `--storage` it takes the XFS volumes mounted right under `/var/lib/keel-vm`, by the name of the
directory. Without `--bridge`, and while the policy names none, it takes the only bridge with a network card
in it, for untagged traffic; a bridge of Docker, Podman or libvirt does not count, and of two it takes none
and names both. It makes no bridge. Where there is none, it prints the lines that make one out of the
addresses, the routes and the MAC of the card, for netplan, systemd-networkd or ifupdown, whichever the
server uses, with `--check` as well. `netplan try` does not take a bridge that has parameters, so the lines
go with `netplan apply`. On some clouds cloud-init writes its settings of the network again at every start,
over the ones a person made: when a file of cloud-init is among the settings, the command that keeps
cloud-init from the network comes before the lines. When a bond, a VLAN or anything else that is not a card
itself carries the default route, it says the same in words: ready lines would replace those that make the
bond. It does so as well, and names them, when the card has routes the lines would lose: any in any table
that is neither the first default route nor one the kernel, a router advertisement or the DHCP the bridge
asks brings back. The lines for ifupdown carry one address of a family, so with ifupdown it does so too for
a second one, for a fixed IPv4 address beside a lease and for an IPv6 gateway without a fixed IPv6 address.
An IPv6 address with a lease and a prefix of 128 is one of DHCPv6, so the bridge asks for it. A bridge that
asks DHCP does so under a new identifier, and the lines warn that some servers give it another address. An
entry of netplan may describe the card under another name, by `match` and `set-name`; the text says that this
entry is the one to change then.

A restart of `libvirtd` that is due is marked in `/run/keel-setup` before what makes it due, the installation
or the closing of a socket, and the mark goes after the restart. So a run cut off between the two leaves the
next one something to do, and a daemon that still listens at a closed socket does not pass for a finished
setup. While the packages are installed, the sockets of libvirt listen before its user is there, and whoever
asks then, the probe of the agent for one, has systemd start a `libvirtd` that ends at once, until it starts it no
more. So a restart refused as `start-limit-hit` is asked for once more after `systemctl reset-failed`, for the
sockets too: a restart brings them along, systemd counts their starts as well, and a `libvirtd` nobody asks ends
after two minutes, so without its socket it would not come back. Any other failure is told as it is. When
machines of others have come in between, the daemon is not restarted for the socket, and the command says that
it still listens.

A server without a volume or a bridge is a success: the section is there, and the last lines say what is
missing and which command adds it. After a run these lines are the rows of the stage `running`. When any
other row of it is a `fail`, `libvirt` or `isolation` for one, all the work is done and the command ends with
an error (`not_ready`).

What else stops it, stops it before the first change, with a key in `refusal`:

| Key | When |
|-----|------|
| `not_debian`, `no_virtualization` | the server does not run Debian 13 or runs Proxmox VE, told by its packages or by `/etc/pve`; has no `/dev/kvm` |
| `policy`, `section`, `policy_layout`, `new_policy` | `agent.yaml` is not read, its section `vm` breaks a rule, is written in a way nothing can be added to, or would break a rule with what was asked for |
| `source` | only after the source was added: apt does not work with it, as when the server names `trixie-backports` with another `Signed-By`; the source and the pin are taken away again, and nothing is installed |
| `old_libvirt` | a libvirt older than 12.8.0 is installed; the text has the commands that upgrade it. The same key comes after `apt-get update` when apt offers no newer one: then the source is there, and nothing is installed |
| `libvirt_silent` | libvirt is installed and does not answer in 30 seconds, so nobody knows whose machines it keeps. The same key comes when the one just installed does not answer |
| `storage` | the directory is not there, lies on the volume of the system, is not on XFS that clones files, is open to others, holds something or belongs to another storage |
| `bridge` | there is no such bridge, or it does not filter the VLANs it is to carry |
| `described` | `agent.yaml` has this name with another directory or other VLANs; the line is changed by hand |

Machines of others and the network `virbr0` of libvirt stay as they are and run on. The command says that
they are there, and that an upgrade of the system may take libvirt along, since nothing is held then.

`--check --json` prints the JSON of every setup and two lists more: `storages` with `name`, `path`,
`freeMib` and `totalMib`, and `bridges` with `name`, `untagged` and `vlans`, both as they would be in the
policy. A refusal leaves them empty.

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

| What fails | What happens |
|------------|--------------|
| the database, during a session | the beat is answered with `recorded: false` and the session goes on; the node ends it after 3 minutes |
| the database, while a node is greeted | nobody is let in; the panel tries again every second for 15 seconds, then the node calls again |
| the database, while a server enrols | the server goes on waiting |
| the database, at the end of a session | the end is written later; the panel tries again every 5 seconds |
| the database, while an operation is sent | the last known state of the node counts until somebody decides about a node |
| the database, while the facts of an agent are written | they are kept with the session and written with the next beat |
| the certificate, the node or the authority is taken away, by a function or in the database itself | no operation goes to the node any more; the next beat is not recorded, and the session ends as `revoked` |
| the node was given a later number | no operation goes over the session before it; its next beat is not recorded, and it ends as `replaced` |
| the port is taken | the problem `cluster.listen`; the panel works on without its nodes |
| the panel stops | every node hears `stopped`; the panel waits up to 5 seconds for them to leave |
| the panel is killed | the next start writes the last beat as the time the node was lost |
| a node is switched off without a word | the session ends within 30 seconds, or 5 seconds after the node calls again |

`cluster_link.lost_at` is the time since which the node has not been heard: it is written at the end of a
session, kept over sessions that end without a beat, and cleared by the first beat of the next. `clock_ms`
is how far the clock of the node is ahead of the panel's. The reason of an end that begins with `node: ` is
the node's own word; it is shown and never acted upon.
