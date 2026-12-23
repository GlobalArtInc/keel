# Operating Keel

This guide takes someone who has never seen the project from a clean machine to a working KeelDNS
or KeelPanel and through the first weeks of running it. It is short on purpose: every command in
it exists, and each section names the place with the full detail, which is
[deploy/README.md](../../deploy/README.md), the manual of the installer, the processes and the
host agent.

## What you are installing

One installation per host: one binary `keel`, one Postgres database `keel`, one unprivileged
service under the unix user `keel` and one small root process, `keel privileged`, that does what
the service may not. The products are bundles of modules compiled into that binary and switched on
per host:

| Product | Id | What it does |
|---|---|---|
| KeelDNS | `dns` | zones and records served by bind, from the browser, the command line and an API token |
| KeelPanel | `panel` | sites on nginx and php-fpm with certificates, databases, mail, FTP, backups; it creates its sites' zones in KeelDNS on the same host or on a paired host |

Accounts and sign-in are shared by every product of a host. Peers, the pairing of two
installations, are a beta: pair only installations you run yourself.

## What you need

- A clean Debian 12 or newer, or Ubuntu 24.04 or newer, `x86_64`, booted with systemd, not a
  container. A host that already has `/opt/keel` or `/var/lib/keel` is refused.
- Root, and network access to `https://dl.globalart.hu/keel/` and to the distribution's package
  mirror.
- For KeelPanel, a host name that points at the machine if you want a Let's Encrypt certificate.

## Install KeelDNS

```
curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product dns --yes
```

The installer verifies the signature of the release manifest with a key embedded in the script,
installs Postgres from the distribution if it is missing, creates the user `keel`, the database
and the units, installs and prepares bind, and starts the service. Every step announces itself
with `==>`; a failure names the step and exits with a non-zero status. At the end it prints three
things: the https address of the panel, the fingerprint of the generated certificate and a
one-time setup link.

By default the service listens on `127.0.0.1:1500`. From another machine, forward the port:

```
ssh -L 1500:127.0.0.1:1500 root@<host>
```

then open the setup link with `localhost` as its host. The browser warns once about the
self-signed certificate: compare its fingerprint with the one the installer printed. The setup
link creates the first administrator and signs them in. To listen on another address, pass
`--listen <address>:<port>` to the installer.

Check that everything runs:

```
systemctl status keel keel-privileged keel-update.path
runuser -u keel -- keel doctor
```

`keel doctor` prints one line per check, `ok`, `warn` or `fail`, and exits with status 1 when a
check fails. Only `keel privileged` runs as root; `ps -eo user,comm | grep keel` shows it.

## Create the first zone

The installer of `--product dns` has already installed bind, created the two directories Keel
writes into and the include line, and started `named`: `named-checkconf -z` passes and
`systemctl status named` shows it running. On a host that enabled `dns` later with
`keel product enable dns`, install the packages and prepare them once by hand:

```
apt-get install -y bind9 bind9-utils bind9-dnsutils
install -d -m 0755 -o root -g bind /etc/bind/zones /etc/bind/keel
install -m 0644 -o root -g root /dev/null /etc/bind/keel/keel-dns-zones.conf
echo 'include "/etc/bind/keel/keel-dns-zones.conf";' >> /etc/bind/named.conf.local
named-checkconf -z && systemctl reload named
```

Then create a zone on the Zones screen of the panel, or from the command line:

```
runuser -u keel -- keel ctl dns.zone.create --as <login> name=example.test
runuser -u keel -- keel ctl dns.zone.list --as <login> --out table
dig @127.0.0.1 example.test SOA
```

The zone file is written after the transaction commits, checked with `named-checkconf`, and bind
is reloaded. A zone whose check fails turns to `error` with the tool's output, raises a problem
and leaves the previous file and the running bind as they were. Set `dns.nameserver` and
`dns.hostmaster` in `/etc/keel/config.yaml` to the real names of your name server; the defaults
are placeholders. The details are in "Running KeelDNS" of the manual.

## Install KeelPanel

On a clean host:

```
curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product panel --yes
```

The installer installs the distribution's packages of the panel, nginx, php-fpm, MariaDB,
Postfix, Dovecot and vsftpd, and prepares their directories and configuration; the full list and
what each module touches are in "Running KeelPanel" of the manual.

On a host that already runs KeelDNS, enabling the product switches the modules on and restarts
the service once, and one login then sees both products, but it installs none of the panel's
daemons: install the packages and prepare the directories and configuration as "Running
KeelPanel" describes first.

```
runuser -u keel -- keel product enable panel
```

A site, with its zone and a Let's Encrypt certificate, is created by the wizard of the Sites
screen.

## Add a secondary name server

An installation with `dns`, KeelDNS alone or KeelPanel with its own `dns`, can hand all its zones
to a second installation of KeelDNS on another machine. That machine serves them as a secondary:
bind copies each zone from the primary by a zone transfer signed with a key that only the pairing
creates, the primary tells it about every change within seconds, and every zone of the primary
lists the secondary in its `NS` records. Nothing else of the primary is shared, and the secondary
keeps answering from its copies if the primary goes away.

You need:

- two installations, the primary with `dns` and the secondary with `dns`, each with its own
  administrator; pair only installations you run yourself, since peers are a beta;
- port 53, `tcp` and `udp`, open in both directions between the machines, and open to the world on
  the secondary if it is to be a name server of your domains; the secondary reaches the primary
  on its panel port (1500 by default), and the primary never calls the secondary's panel;
- the secondary trusting the certificate of the primary: copy `/var/lib/keel/tls/cert.pem` of the
  primary to the secondary and run there

```
install -m 0644 cert.pem /usr/local/share/ca-certificates/keel-primary.crt
update-ca-certificates
systemctl restart keel
```

- a name for the secondary, such as `ns2.example.net`, that is not the name server of the primary
  (`dns.nameserver` in `/etc/keel/config.yaml`, which must be a real name by now) and resolves to
  the secondary's address, and the license feature `dns.secondary`. Without the feature the
  screens and calls below are refused; servers registered earlier keep transferring.

In the console, in this order:

1. On the primary, open DNS, Name servers, Secondary servers and press Pairing code. The code
   shows once.
2. On the secondary, open System, Settings, Peers, press "Pair with an installation" and enter the
   address of the primary and the code.
3. On the primary, press New server on Secondary servers, choose the Link of the secondary, enter
   its Name server and, unless the name resolves from the primary, its Notify addresses.
4. On the secondary, open DNS, Name servers, Primary servers, press New server and choose the Link.
   Transfer addresses stay empty when the address of the link is the one the primary's bind answers
   on.

The same by command, on the primary and the secondary as the user `keel`:

```
runuser -u keel -- keel ctl dns.secondary.pair_code
runuser -u keel -- keel ctl peer.create url=https://<primary>:1500 code=<code>
runuser -u keel -- keel ctl peer.list
runuser -u keel -- keel ctl dns.secondary.create peer=<link on the primary> nameserver=ns2.example.net
runuser -u keel -- keel ctl dns.primary.create peer=<link on the secondary>
```

The secondary copies the list of zones every minute, so the zones appear in DNS, Name servers,
Secondary zones within about a minute and `dig @<secondary> <zone> SOA +norecurse` answers with the
flag `aa` and the serial of the primary. At your registrar, set the name servers of each domain to
the primary's name and the secondary's, with glue records when the names lie inside the domain.

To see whether it keeps up: on the primary, Secondary servers shows Last pull and Behind for each
server, and the problem `dns.secondary.unseen` or `dns.secondary.behind` is raised after ten or
fifteen minutes; on the secondary, Secondary zones shows each zone's Serial next to its Loaded
serial, and the problems `dns.replica.behind` and `dns.primary.failed` name a stuck primary. A
zone is Waiting: the name is taken while a local zone or another primary's copy has its name, and
is served once that is gone.

Pressing Rotate key on the primary replaces the secret; the secondary takes it within a minute
and answers throughout. Deleting the server on the primary stops its transfers at once and takes
it out of the `NS` records. The secondary does not lose anything by that: it keeps serving the
copies it holds until their `SOA` expires, and raises `dns.primary.failed`. Its administrator ends
the copy by deleting the primary on the secondary, which removes the zones, their files and the
include, or by deleting the link.

## Run it

| Task | How |
|---|---|
| See the health of the host | the screen Health, or `runuser -u keel -- keel doctor` |
| Take a backup | `runuser -u keel -- keel backup`; add `--with-secret-key` to include the data key, sealed under a passphrase from `KEEL_BACKUP_PASSPHRASE` |
| Restore a backup | stop the service, `runuser -u keel -- keel restore <archive>`, copy `agent.yaml` from the tree the command names to `/etc/keel` as root, restart `keel-privileged.service`, start the service; the archive is checked against the binary first |
| Update | the screen Updates, or `runuser -u keel -- keel update check` and `keel update apply --wait`; `keel update rollback` returns to the previous version |
| Change what is enabled | `runuser -u keel -- keel product list`, `keel product enable <id>`, `keel product disable <id>` |
| Install a license lease | `runuser -u keel -- keel license install <file>` |
| Collect what support needs | `runuser -u keel -- keel support-bundle`; secrets are redacted |
| Reset a password | `runuser -u keel -- keel ctl auth.password.set principal=<id> password=<new>` |

The commands marked `keel` run as the unix user `keel`: the control socket admits that user and no
other, root included. Backups stay in `/var/lib/keel/backups/` until you copy them off the host.
An update drains the task queue, takes a dump of the database, hands the new version to the root
unit and keeps the previous version for a rollback. It reads only a head of the release channel
that is signed and has not expired.

## When something is wrong

| Symptom | Look at |
|---|---|
| The panel does not open | `systemctl status keel`, `journalctl -u keel -f`, `curl -sS --cacert /var/lib/keel/tls/cert.pem https://127.0.0.1:1500/readyz` |
| A zone is in `error` | the problem `dns.zone.failed` and the tool's output on the zone; the previous zone file is still served |
| A host operation fails with a timeout | the limits in `/etc/keel/agent.yaml`, section `timeouts`; "The host agent" of the manual |
| A package operation is refused | the allowlist, section `packages` of `/etc/keel/agent.yaml` |
| The update says the head expired | the channel's head is re-signed weekly; try again later, or read `keel update check` |
| You need help | `keel support-bundle`, then send the archive |

## The commands of this guide

Every command name used above exists in the binary of the version this guide ships with; the
checks of the repository run these lines against it:

```sh check
keel --version
keel product --help
keel doctor --help
keel backup --help
keel restore --help
keel update --help
keel license --help
keel support-bundle --help
keel ctl --help
```

## What is not in this release

The plugin host and the cluster of nodes are not built into the release binary. Peers are a beta.
The FTP directory of a hosting user is confined by its name, not by a root-owned jail. The full
list of what is left to later milestones is at the end of the manual and in
[docs/plan.md](../plan.md).

## Where the detail is

- [deploy/README.md](../../deploy/README.md): the installer's flags, the processes and who runs
  them, the host agent and its policy, KeelDNS, KeelPanel, licenses, updates, backups, diagnostics,
  uninstalling.
- [docs/design/09-operations.md](../design/09-operations.md): the design of the operator plane and
  the release channel.
- [docs/design/06-host.md](../design/06-host.md): the boundary between the service and the root
  process.
