# KeelGuard: the firewall of a server

Status: the specification of the first release. The rules crate `keel-guard-rules` is in the
repository, and so is `keel-guard-agent`, everything the agent does with them, both with tests that
load their tables into the kernel of a Debian 13 machine. So are the module, the functions of the
panel, the screen "Server → Firewall" and the product bundle, built only with the cargo feature
`guard`.

The protection from guessing passwords, section 11, has its table, its operations of the agent and its
commands of root. Its functions of the panel, its screen and the installation of fail2ban from the panel
are not there yet: until then root installs the packages `fail2ban` and `python3-systemd`, and without
them turning on is refused.

KeelGuard, product id `guard`, filters what reaches the server itself over TCP and UDP. It is off
until a person turns it on, and turning the product on does not turn the firewall on.

The one requirement above all others: **an administrator cannot lock themselves out.** Everything
below follows from it.

The firewall is proved on Debian 13 alone. On any other system, and where the system cannot be told,
nothing is changed or drawn again and the screen says why; turning off and going back work everywhere,
and turning off does not wait for anything else the agent is doing.

## 1. What is filtered

- Only incoming TCP and UDP to the server. `forward` and `output` are not touched, and neither are
  ICMP, ICMPv6 and the other protocols.
- Rules only allow. Everything else from outside is dropped, so their order does not matter.
- `lo`, established connections and the DHCPv4 and DHCPv6 replies to this server are always allowed.
  A related connection is allowed only as the data connection of FTP, to a port from 1024 up.
- A bridge without a physical card, bond or default route behind it is not filtered: the containers
  and virtual machines of the server reach its resolver and address service through it, and a new
  network must work before the rules are drawn again. A bridge that leads outside is filtered like a
  card.
- A published container port goes through the translation of its engine into `forward`, past these
  rules. Over IPv6 the proxy of the engine may serve it instead, through `input`, so the ports that
  proxy listens on, outside loopback, are open to everyone while it listens there; the duty of the
  agent follows them. The list shows such a port as opened by a container. The
  table of [15-containers.md](15-containers.md) is another table and stays as it is.
- A firewall of the hosting company or of a router is not visible from the server.

The table is `inet keel_guard`. The rules live on the server, held by the agent: the database of the
panel has none, so a restored copy of the database brings no rules with it.

## 2. A rule

A rule has a service or a set of ports, who may reach it, and a note. Who may is everyone or a list of
addresses and networks; an empty list is refused. A set holds at most 200 rules, a rule at most 200
addresses and 200 ranges of ports, and a note at most 200 characters.

| Service | Ports |
|---|---|
| `ssh`, `panel`, `nodes` | the ports found on the server, section 5 |
| `web` | TCP 80 and 443, UDP 443 |
| `mail` | TCP 25, 465, 587, 110, 143, 993, 995, 4190 |
| `dns` | TCP and UDP 53 |
| `ftp` | TCP 21, the passive range of the FTP server where it has one, and the connection tracking helper where the server says it needs it |

`always_from` in the policy of the agent names networks to which SSH and the panel are open whatever
the rules say. Only root changes it, in `agent.yaml`.

Text that reaches nftables holds numbers, networks and interface names that match
`[A-Za-z0-9_.@-]{1,15}`, and nothing else: a note never gets there.

## 3. Going back is done by the kernel

A change that closes anything is a trial. The new rules act while an element of a set with a timeout
of 120 seconds lives:

```
chain input {
  type filter hook input priority filter; policy accept;
  iif "lo" accept
  meta l4proto != { tcp, udp } accept
  meta nfproto @trial goto next
  goto now
}
```

`next` holds the new rules and `now` the rules from before, or a single `accept` when the firewall was
off. Each of the two has its own set of the bridges that lead outside, `uplinks` for the new rules and
`former_uplinks` for the old ones, so a bridge that has just got a card is filtered by the new rules
and, until they are confirmed, not by the old ones. A connection over a bridge that is not filtered
is recorded in a trial all the same, and an old connection of the entry is reset there too. When the element
expires, the next packet takes `now`. No process takes part, so a crashed or
hung agent, an update of Keel or a full disk do not stand in the way. The timeout is measured on the
monotonic clock of the kernel. The table is replaced in one transaction.

On disk a version becomes the current one only after it is confirmed, by one rename of a symbolic
link. A reboot in the middle of a trial therefore brings back the rules from before.

A version is saved whole: the rules together with the facts about the server they were drawn from,
`always_from` and the bridges. The rules from before are built from the saved version alone, never from
the facts of today. A field added to a version later needs a default, or a saved one cannot be read;
and the ports of a named service are read from the program, so they may only grow.

Beside a version lies the boot it was tried in, so a reboot is told from a time that ran out, and
what is left of a trial that went back is its link, renamed to `expired`, `rebooted` or `reverted`: it
takes no room on the disk, and the same change asked again is not tried again. A saved version with a field the program does not know, as after going back to an
older release, is neither dropped nor read as empty: nothing is changed, the loaded and the confirmed
rules stay, and the panel says so.

Loading rules and moving links happen under a short lock of their own, after the links are compared with
the ones the step began from; `keel guard off` takes that lock alone and goes on without it when it is
stuck. A change marks what it asks with a link `asked`, which turning off removes, so a change that was
on its way cannot turn the firewall back on. The tables are checked by `nft` before anything on the disk
points at them.

A change that only opens, and turning the firewall off, take effect without a trial. One trial runs
at a time. Whether a change closes anything is judged on two whole versions, so a port or a
network of `always_from` that is gone and a bridge that now leads outside count too, and a comparison too large to finish counts as
closing.

## 4. Confirmation comes from a new connection

A browser keeps its HTTP/2 connection and established connections pass the rules, so a button pressed
over the old connection would prove nothing. The table proves it instead:

- it records the address and port of every connection whose SYN the new rules let through to the
  ports of the panel, of the entry of the administrator and of SSH;
- three seconds after the change it answers the segments of the older connections of the
  administrator to the port of their entry with a reset, so the browser opens a new one;
- the agent confirms only when the connection of the confirming request is among the recorded ones.

The entry is where the administrator's browser really connects:

| The peer of the request is | Entry | What proves it |
|---|---|---|
| another host: the browser, a NAT, a proxy on another machine | the peer, on the port of the panel | its address and port are recorded |
| this server, and the proxy names who it was connected from | that address, on the port of the site | that address and port are recorded |
| this server, and nobody else is named, as with a tunnel of SSH | none | nothing: the screen gives the command for root before the change |

The test is "not a SYN", not the state of connection tracking: where tracking was off before, a
segment of an old connection counts as new.

SSH connections are never reset. A person who cannot confirm in the browser runs `keel guard keep`
as root over a new SSH connection or on the console of the server.

The confirmation proves the way to the panel, not to SSH. SSH is checked by calculation against the
sessions that are open, and the screen says whether a new SSH login has been seen.

A connection from a link-local address may wait instead of being reset. Every interface with a
link-local address has a route to `fe80::/64`, a card as much as a bridge of a container engine, a
`veth` or a tunnel, and the reset is routed without the interface the connection came in by, so it
can leave by the wrong one. Such a connection still cannot confirm: it gets no answer. A new
connection confirms, but nothing promises that one is opened within the 120 seconds by itself: the
person reloads the page or the client connects again, or `keel guard keep` is run, and otherwise the
change goes back.

## 5. Ports of the panel and of SSH

The agent takes them from the listening sockets, and for SSH also from `ssh.socket` and `sshd -T`;
`dropbear` is SSH too. When SSH runs and no port is found, or the port of the panel cannot be told, the
change is refused. SSH that is stopped is no way in: the firewall turns on, and the duty adds its
ports when it starts, if the rules have the service `ssh`. Before a change it checks everyone who is connected now:
the administrator of the panel, the peers of SSH and the joined servers. A change that would lose one
of them is refused until the person accepts that loss by name, and the trial runs all the same.

Someone who comes in through a tunnel of this server, or by a route that cannot be told, is also lost
when an open UDP port is closed: the tunnel lives on as an established connection and cannot be set up
again.

A port that moves later is added to the rules by the agent, never removed, so moving the port of
`sshd` does not lock anyone out. So are a new network of `always_from` and a port the proxy of a
container engine starts to listen on; a port it leaves is removed. So is a bridge that starts to lead
outside: it is then filtered by the
rules the card behind it was filtered by. The panel of the joined servers is the listener of
`cluster.listen`.

## 6. A firewall that is already there

The firewall of Keel is not turned on beside another one. The conflict is decided by what the rules
do, read from the whole rule set of the kernel, not by a list of programs:

| Found | Verdict |
|---|---|
| `ufw` enabled, `firewalld` active or enabled | conflict, by name |
| a base chain of `prerouting` that drops by policy | conflict |
| a base chain of `input`, `ingress` or `netdev` that drops by policy, or reaches a `drop` or a `reject` | conflict, with the table and the chain |
| `notrack` or an `iptables` `CT` target, the chains of a cluster network, the old `iptables` | conflict |
| a rule that cannot be understood | conflict |
| chains that only accept, as Debian, a container engine or a virtual network leave them | no conflict |
| the chains of a ban list, when each of their rules names its sources, or of an overlay network | no conflict |

A `drop` under a condition in a foreign `prerouting` is not looked at: a container engine puts its own
there. One without a condition is a conflict.

Keel changes no foreign rule and turns nothing off.

## 7. Boot, removal and root

A unit loads the confirmed file with `nft` itself before the network is up, so a broken update of Keel
does not stop the rules. A file that does not load leaves the server open and raises a problem in the
panel: a locked server with no console is worse than an open one.

`uninstall.sh` removes the unit and the table. `keel guard off` as root opens the server without the
agent, the panel and the database.

The module `guard` requires `host`, and `notify` for its problems. The agent takes a change or a
confirmation from the panel only when the section of `agent.yaml` says exactly `firewall: manage`. With
`watch` it looks, goes back and turns off; with a section it cannot read it only looks and says why,
and `keel guard off` as root still works. The duty runs in all three cases and keeps the ports of the
confirmed rules up to date; an unreadable section adds nothing by `always_from`. Turning off has an
object of its own in the agent and does not wait behind a change. `keel guard keep` asks `yes` on the
terminal itself, so the answer cannot be piped in.

## 8. The functions of the panel

Two permissions, `guard.firewall.read` and `guard.firewall.manage`, both of the level Admin: customers
and resellers see nothing of the firewall. Every change is written to the audit log.

| Function | Permission | What it does |
|---|---|---|
| `guard.firewall.get` | read | the state, the trial with the seconds left and what it changes, the change that went back and why, the other firewalls, the entry of the administrator, the ports of the panel and of SSH, the problems |
| `guard.firewall.off_preview` | read | the ports turning off opens to everyone |
| `guard.firewall.on` | manage | turns on with an answer for every service that listens, or tries again the change that went back, by its id |
| `guard.firewall.keep`, `.revert` | manage | confirms a change, or goes back and dismisses the notice of a change that went back |
| `guard.firewall.off` | manage | turns off |
| `guard.port.list` | read | every rule and every port that listens without one: the programs, who may reach it, a mark |
| `guard.port.open`, `.edit`, `.close` | manage | one rule each |

**Who asks.** The kernel fills `arrival` of [05-modules.md](05-modules.md) from the connection of the
request, and the functions hand it to the agent as it is. No function takes it as a parameter: a
request that names one is refused. A call without a connection of its own, as from a task or on behalf
of somebody else, has no `arrival`, and `guard.firewall.keep` refuses it before it reaches the agent.

**Two administrators.** `current` of `guard.firewall.look` is the version in force, and a change names
in `over` the version it was drawn from. The agent refuses a change drawn from another one, and checks
the version again under the lock it writes under. A row of the list carries a `revision`, the digest of its rule, and `edit`
and `close` name it, so a rule that somebody changed after the list was read is not written over.

**One port, one rule.** `on`, `open` and `edit` refuse a rule that shares a port of one protocol with
another rule, and name that rule. The duty can still bring two together, when SSH moves to a port that
is open already, and a container opens its ports past the rules. So who may reach a row is told by
every rule, `always_from` and every published port that touches its ports, and is never told narrower
than it is; `own` is what the rule of the row says, and `overlaps` names the others. A row whose ports
all belong to containers is shown as opened by a container. A database inside a wider rule keeps a row
of its own. A rule whose port moved into a container since stays and stands in the way of no other
change: the agent refuses only a new or changed rule for such a port.

**The program of a row** is what a person calls it, for the eye alone: `postfix` for the units
`postfix.service` and `postfix@*.service`, `keel` for the binary of the panel, the name of the file
where the kernel cut the name of the process at 15 characters and the file goes on from there, and the
name of the process otherwise. The file is not taken blindly: a server may be a link to another program, and a script runs
under its interpreter. What the agent decides by, as with `sshd` and `sudo`, never reads this name.

**The ports of DHCP replies**, UDP 68 and 546, are open to a DHCP server whatever the rules say,
section 1. So the row of a DHCP client, or of such a port where nothing listens, is never told closed: it
has the mark `dhcp`, is not offered an answer when the firewall is turned on, cannot be edited, and is
neither in what a change does nor in what turning off opens. A rule somebody made for such a port is
still there to be closed. The clients are `systemd-networkd`, `dhclient`, `dhcpcd` and `NetworkManager`;
any other program on these ports gets only the replies of DHCP past the rules, so its row is a port like
any other.

**A refusal** of the agent keeps its key and gets a code and its parameters. `guard.refused.locks_out`
is a conflict whose `losses` list everyone who would lose the way in, as `{ who, address }`; the same
request with those of them in `accept` that the person agreed to lose is tried. Nothing accepts a loss
on its own.

| Code | Keys under `guard.refused.` |
|---|---|
| forbidden | `policy`, `watch_only` |
| validation | `rules` |
| conflict | `system`, `busy`, `pending`, `no_trial`, `rolled_back`, `id_taken`, `changed`, `conflict`, `published`, `panel_unknown`, `ssh_unknown`, `no_entry`, `not_entered`, `locks_out` |
| unavailable | `unknown`, `broken`, `disk`, `not_loaded` |
| internal | `answer` and any key the panel does not know |

## 9. The screen

"Server → Firewall", `monitor/firewall`, is the view `guard.firewall` of the module, for the level
Admin with `guard.firewall.read`. The product has no menu group of its own. The list is the shared
list of `guard.port.list`; the view adds what a descriptor cannot say: the state with its buttons,
the notices, the dialogs, the card of a trial and the consent to a loss.

- "Turn off" is offered whenever the firewall is on, also where nothing may be changed: with `watch` and
  on a system that is not proved.
- The card of a trial is drawn from the answer to the change itself. Where the answer was lost, or it
  was no trial, the state is read again while nothing answers or the server is busy.
- While a trial runs the screen shows the card alone and asks `guard.firewall.get` at once and then
  every 2 seconds. The countdown is counted in the browser from `left` and the moment the request was
  sent, by the steady clock and by the clock of the day, whichever went further: it is never longer than
  the one on the server, also after the computer slept. It goes on while nothing answers, and then the
  card offers no button and says that the former rules return by themselves, unless "Keep" was pressed
  and not refused: then it says that the change may stay. When the time is up it claims neither.
- "Keep" is offered once `isEntered` says that a new connection was seen and while time is left. A lost
  answer, `guard.refused.busy`, `host.error.busy` and `not_entered` are asked again until the time is up.
- "Revert now" ends a confirmation that is on its way, and nothing confirms after it. The confirmation
  may have reached the server first; `no_trial` then says so, and the screen tells in plain words that
  the change stays.
- A dialog cannot be closed while its change is on its way, and a refusal is shown in it. A change whose
  dialog or page is gone, as after the back button, asks for no consent.
- An action without an answer is told as such, never as done. Turning off and going back wait for the
  answer as long as a change does, for the agent may be waiting for its lock.
- The cover of a restarting panel stays off the page while the card is shown: a trial that closes the
  way in looks to the shell like a restart.
- A refusal `locks_out` opens the consent, one tick for every party, and the same request goes again
  with those in `accept`.

## 10. What the stand proves and leaves out

`hack/guard-stand/run.sh` runs the firewall on two Debian 13 machines and judges it from the second
one, over IPv4 and IPv6. The second machine is also the router of the server, with router
advertisements of short lifetimes, DHCPv6 and DHCPv4, and at the end a node of its panel.

What it shows about an administrator on a link-local address: the old connection is reset when the
route to `fe80::/64` of the card it came in by is the first one, and gets no answer, the reset leaving
by the other card, when the route of that one is first. The stand puts the routes in either order by
hand.

What it shows about DHCP, with `systemd-networkd` of Debian 13 as the client, once no rule names port
68/udp or 546/udp. The client reads the replies of DHCPv6 behind the filter: a lease is given, and
renewed, and a chain after the firewall counts the reply to the renewal as a new connection, so the
line of port 546/udp is what let it in. Of DHCPv4 the client reads the replies to a discovery and to
a rebind before the filter, and the reply to a renewal, which it asks of its server alone, behind it.
That reply belongs to an established connection and is let in as such, not by the line of ports 67
and 68. So that line is shown by one count alone: the reply to a rebind, new to connection tracking,
passes the firewall. No lease shows it, since this client would read that reply anyway: when another
table drops every reply behind the firewall, the reply to a renewal is lost, and the rebind keeps the
lease.

The stand does not show:

- an address that is renumbered, temporary addresses, prefix delegation and the resolvers a router
  advertises;
- a DHCPv6 lease that is rebound, and a DHCP client other than that of `systemd-networkd`;
- a DHCPv4 lease that is kept because of the line of ports 67 and 68;
- the order in which a server holds its routes to `fe80::/64` by itself, and a reset that leaves by a
  bridge, a `veth` or a tunnel;
- a node that reaches its panel over IPv6 or through a translation of addresses;
- `guard.firewall.off_preview` and the screens of the panel, since it speaks to the functions;
- an arm64 server;
- a firewall of the hosting company in front of the server.

## 11. Protection from guessing passwords

fail2ban reads the journal and counts refused sign-ins; Keel blocks. Each jail calls
`keel guard block <service> <address>`, and the address goes to the table `inet keel_guard_blocks`. The
firewall need not be on for it. Nothing here forwards a ban to a rule of fail2ban itself, so there is one
place that says who is blocked.

**The lines of the journal are written by the guesser.** What they can do is bounded in this order:

- A jail reads the journal by the fields systemd itself sets: `_SYSTEMD_UNIT` of `ssh.service`,
  `dovecot.service` or `vsftpd.service`, and for SSH `_UID=0` beside it, since a process of a person can
  stay in the unit of sshd. The name of the program in a line is not asked: anybody can write it.
- The filters of mail and FTP are those of Keel and are anchored on what the service writes after the
  login name. The ones of Debian miss the refusals of dovecot 2.4 and can take an address out of an FTP
  login name. SSH uses the filter of Debian.
- The command takes one of three services and one address, nothing else, and never a name or a network.
- Loopback, the addresses of the server and the allowlist are refused by the command, left out by the jail
  and accepted by the table before any block. The mail client of the browser signs in from the server
  itself, so nobody is locked out of the mail by it.

**The table.** Its chain runs just before the one of the firewall. It accepts `lo`, a local source and the
allowlist, then drops what comes to the ports of a service from an address blocked for that service, open
connections included, as a guesser can go on in one. A block closes the ports of its service alone: those
of sshd; 110, 143, 465, 587, 993, 995 and 4190 for mail; the port of vsftpd. Port 25 takes no password and
stays open, and the ports of the panel and of its nodes are never closed. Over IPv6 the whole /64 is
blocked. Every element of the table has a timeout of at most the term, so no block outlives it, whatever
happens to fail2ban. The number of refusals, the moment and the last address stand in the comment of the
element, as digits.

**The allowlist** holds the address of the administrator who turns the protection on, the networks people
add and `always_from` of `agent.yaml`. Turning on with an empty one is refused. A network wider than /8 or,
over IPv6, /32 is refused, and a single IPv6 address stands for its /64. A new network lifts the blocks
inside it.

**How many attempts.** sshd writes two records for a refused password of a login nobody has, `Invalid user`
and `Failed password`, and one for a login that exists. The threshold of its jail is therefore twice the
number of attempts: nobody is blocked before that number, and a guesser of an existing login gets twice as
many. Refused public keys are not counted (`publickey=ignore` of the filter), as a program offers several
before it asks for the password. The number in the list is that of the records.

**What is protected** is found on the server and followed by the duty: sshd; dovecot and vsftpd when their
configuration is the one of Keel and writes refusals to the journal. A service an earlier release set up
lacks those lines until `keel panel setup mail` or `keel panel setup ftp` runs again, and is named as such
and not as protected; neither is one with a configuration of root or one that logs elsewhere.

| `lacks` | Meaning |
|---|---|
| `setup` | the setup of Keel has to run again |
| `foreign` | the configuration is not the one of Keel, which leaves it alone |
| `journal` | the service does not write refusals to the journal |

**Settings of root.** Any `*.local` of `/etc/fail2ban`, any other file in `jail.d` or `fail2ban.d` but
`defaults-debian.conf`, and any file of the package that `dpkg --verify` finds changed means that somebody
runs fail2ban already. Turning on is then refused with the names of the files and changes nothing.

**State.** `/var/lib/keel-guard-blocks/state.json` holds the settings, the allowlist and the ports, and is
written first. Everything else is drawn from it: the table in one transaction with the blocks it had, then
the files `keel-guard*.conf` in `action.d`, `filter.d` and `jail.d`, then fail2ban reads them. The jail of
Debian for sshd is off meanwhile. A block takes the lock of the table alone, so fail2ban never waits for a
change that waits for fail2ban.

After a reboot or `nft flush ruleset` the first block or the duty, every 30 seconds, draws the table again,
always with the allowlist in the same transaction, and fail2ban repeats the blocks it remembers with the
time they have left. A fail2ban that does not run is named and not started: `stopped`.

Turning off marks the state first, so a late call of fail2ban blocks nobody, then removes the table and the
files. fail2ban is stopped and disabled, or goes back to the jails of Debian when it ran before. The duty
ends a turning off that was cut short, and `uninstall.sh` does the same.

| Operation of the agent | What it does |
|---|---|
| `guard.blocks.look`, `.list`, `.allowed` | the state, the blocked addresses, the allowlist |
| `guard.blocks.on`, `.tune`, `.allow`, `.disallow`, `.unblock` | the changes; only with `firewall: manage` in `agent.yaml` |
| `guard.blocks.off` | turns off, also with `firewall: watch` |

As root, `keel guard blocks` lists the blocked addresses and `keel guard unblock <service> <address>` lets
one in again without the panel; fail2ban forgets it as well.

Left out on purpose: fail2ban counts each address by itself, so guesses spread over the addresses of one
/64 are counted apart. The servers connected to the panel are not in the allowlist: the agent sees who is
connected to port 1501, not who has proved to be a node, and that port is never closed anyway.

`hack/guard-stand/guesses.sh` proves it on a Debian 13 machine: real guesses over SSH, IMAP, submission and
FTP from another network namespace, crafted logins, forged lines, `nft flush ruleset`, a reboot, turning
off and `uninstall.sh`. It does not show an arm64 server, a real mail client of the browser, or how the
table behaves with tens of thousands of blocks; it holds 65536 for each service and family.
