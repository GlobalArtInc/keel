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
- For KeelPanel, Debian 13: its mail needs dovecot 2.4, which Debian 12 and Ubuntu 24.04 do not have.
  And a host name that points at the machine if you want a Let's Encrypt certificate.
- For KeelPanel, a server without mail of its own. When virtual domains are already set up in
  Postfix, Dovecot is already configured, or accounts of the server already have mail that Dovecot
  serves, the installer stops before it changes anything and lists what it found, because the panel
  would replace those settings and hide that mail. Other settings of Postfix, such as `relayhost`, are
  no obstacle. `--yes` does not skip this. Install KeelPanel on a clean server; KeelDNS alone,
  `--product dns`, installs on this one too.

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

By default the service listens on `0.0.0.0:1500`, every address of the server, so open the setup
link the installer printed. The browser warns once about the self-signed certificate: compare its
fingerprint with the one the installer printed. The setup link creates the first administrator and
signs them in. Close port 1500 to networks you do not trust with a firewall, or pass
`--listen 127.0.0.1:1500` to the installer and, from another machine, forward the port:

```
ssh -L 1500:127.0.0.1:1500 root@<host>
```

then open the setup link with `localhost` as its host. To listen on one address alone, pass
`--listen <address>:<port>`; the generated certificate then names that address.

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
`systemctl status named` shows it running. Turning KeelDNS on later in Installation, Products does the
same. On a host that enabled `dns` with the command `keel product enable dns`, run as root:

```
keel dns setup --check
keel dns setup
```

The first command shows what would be changed and changes nothing. The second installs bind when it is
missing, makes the two directories and the empty index, adds the include line to
`/etc/bind/named.conf.local` and lets `named-checkconf -z` pass. A bind that was there and is
stopped stays stopped; `keel dns setup --turn-on` enables and starts it. A configuration the command
does not understand is refused before anything changes, with the file and what to do.

Then create a zone on the Zones screen of the panel, or from the command line:

```
runuser -u keel -- keel ctl dns.zone.create --as <login> name=example.test
runuser -u keel -- keel ctl dns.zone.list --as <login> --out table
dig @127.0.0.1 example.test SOA
```

The zone file is written after the transaction commits, checked with `named-checkconf`, and bind
is reloaded. A zone whose check fails turns to `error` with the tool's output, raises a problem
and leaves the previous file and the running bind as they were. Open DNS, Zones, Settings and enter
the real names of your name servers and the address of the administrator: exactly these names go
into the `NS` records of every zone, in that order, and the zones that exist are updated within
minutes. The same by command:

```
runuser -u keel -- keel ctl dns.settings.edit nameservers='["ns1.example.net","ns2.example.net"]' hostmaster=admin@example.net
```

While nothing is entered, the names come from `dns.nameserver` and `dns.hostmaster` in
`/etc/keel/config.yaml`, whose defaults are placeholders. The details are in "Running KeelDNS" of
the manual.

## Install KeelPanel

On a clean host:

```
curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --product panel --yes
```

The installer installs the distribution's packages of the panel, nginx, php-fpm, MariaDB,
Postfix, Dovecot and vsftpd, and prepares their directories and configuration; the full list and
what each module touches are in "Running KeelPanel" of the manual.

It also installs PostgreSQL when there is none. That one, on `127.0.0.1:5432`, holds the data of the
panel itself, and Components do not list it. The row PostgreSQL there is the server for clients, which
is separate and not installed until somebody asks for it: [below](#postgresql-for-clients).

On a host that already runs KeelDNS, turn KeelPanel on in Installation, Products: the panel installs
nginx and PHP when they are missing, restarts once, and one login then sees both products. Mail, FTP
and MariaDB have buttons of their own in Installation, Components.

The command `keel product enable panel` installs none of the panel's daemons. Before it, prepare the
web, the mail and the FTP server as root:

```
keel panel setup web --check
keel panel setup web
keel panel setup mail --check
keel panel setup mail
keel panel setup ftp --check
keel panel setup ftp
```

The panel does the same without a command: Installation, Components, Turn on installs the programs of the
web server, the mail server, the FTP server or DNS when they are missing and starts them.

With `--check` a command shows what would be changed and changes nothing. A web, mail or FTP server that was
there and is stopped stays stopped; the same command with `--turn-on` enables and starts it.

`keel panel setup web` installs nginx and PHP on Debian 13 when they are missing and makes the
directories of the sites, certificates and backups. It refuses before anything changes when another
program holds port 80 or 443, nginx already has a configuration of somebody else or the package `php-fpm`
of the server is not PHP 8.2, 8.3 or 8.4. Uploads and downloads of the file manager work after the next
restart of `keel.service`. Enabling the product restarts it, and so does Turn on of the web server when it
installed the programs; after the command on a server where the product is on already, run
`systemctl restart keel`.

`keel panel setup mail` installs Postfix and Dovecot when they are missing and points them at the
mailboxes of the panel. When another mail server is installed, or `/etc/postfix/main.cf` already serves
virtual mailboxes of its own, the command refuses before anything changes and says what to do. When the mail
of the programs of the server goes through a filter of the server, the command leaves that as it is and says so
(`own_filter`). The panel does not sign that mail, and mail programs cannot send through this server: keel
opens neither 465 nor 587, because it could not check who writes from which address. Reading over IMAP works.
After you have removed the filter, run `keel panel setup mail` again.

People read and send the mail of a mailbox in any mail program, on a phone or a computer. Enter:

| Setting | Value |
|---|---|
| User name | the whole address of the mailbox, such as `box@example.org` |
| Password | the password of the mailbox |
| Incoming mail (IMAP) | the name of the server, port 993, SSL/TLS |
| Outgoing mail (SMTP) | the name of the server, port 465, SSL/TLS, or port 587, STARTTLS |

The name of the server is what `postconf -h myhostname` prints. Its certificate is self-signed for now, so
the program asks once whether to trust it. When you give dovecot a certificate of your own, run
`keel panel setup mail` after that, and IMAP uses yours; 465 and 587 keep the one of keel. A mailbox sends from its own address and its aliases, in letters
of up to 50 MB; a mailbox of a suspended account sends nothing. Only mailboxes sign in: the users of the
system, `root` among them, cannot read or send mail here with their passwords. Open the ports 465, 587 and 993 in the
firewall of the provider when there is one. After an update from an older version, Mail server is shown as
unfinished under "Components"; finish it there. When the server already has a submission of its own, the
command leaves it alone and says so (`own_submission`).

These letters are signed with the DKIM key of their domain, as the letters of the sites are, once the domain
signs. When a mail program shows an error, this is what it means:

| The server says | What to do |
|---|---|
| `554`, "The letter must have one From with one address ..." | The sender in the mail program is not an address of this mailbox. Enter the address of the mailbox, or add the other one to it as an alias |
| `451`, "This mailbox has reached its limit of 200 recipients an hour ..." | Wait and send again: the limit frees up over the hour. A letter to more recipients than the limit never leaves, so split it |
| `454` or `451`, "Try again later" without a limit | The mail filter of the server does not answer: `systemctl status keel-mail-filter` |

One mailbox sends to 200 recipients an hour, so that a stolen password does not put the server on a block
list. Change the number with `hosting.mail.hourly_limit` in the settings; it is one for all mailboxes and is
in force within a few minutes. When a mailbox reaches it, the panel shows a problem with its address. If
nobody there has sent that many letters, change the password of the mailbox.

`keel panel setup ftp` installs vsftpd when it is missing and points it at the FTP accounts of the
panel; the `/etc/vsftpd.conf` of the package is kept as `/etc/vsftpd.conf.orig`. A running vsftpd with
the file of the package switches to virtual accounts only: open sessions drop, logins of system users
stop working, and it listens on IPv4 only. An `/etc/vsftpd.conf` somebody has changed is refused before
anything changes, unless it is the one of keel with other keys added, such as a range of passive ports;
that one stays as it is.

Then enable the product:

```
runuser -u keel -- keel product enable panel
```

MariaDB is installed after that, from the panel: Installation, Components, Install in the row of MariaDB.

A site, with its zone and a Let's Encrypt certificate, is created by the wizard of the Sites
screen.

## A server behind NAT

The panel finds the addresses of the server itself and fills the main one into new DNS zones, sites and
published containers. When the server has only an internal address, such as `10.0.0.15`, sites do not open
from the internet at it, and Server, IP addresses says so. Open the address there and enter the outside
one: the address of the router or the provider whose ports 80 and 443 lead to this server. With several
addresses, "Make main" chooses the one the panel fills in.

The records of the zones that exist keep the old address. When there are such records, the form offers
"Replace the old address in the DNS records", which changes them in the zones of all accounts.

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

- the names of both servers in DNS, Zones, Settings on the primary, such as `ns1.example.net` and
  `ns2.example.net`, each resolving to its server.

In the console:

1. On the primary, open DNS, Zones, Secondary servers and press Add server, then Save. The page
   shows the address of this panel and a code that works once and for ten minutes.
2. On the secondary, open DNS, Zones, Primary servers and press Add server. Enter that address and
   that code and press Save.

The secondary then appears under Secondary servers of the primary by itself, and its zones under
Zones, both within two minutes. The primary sends its notices to the addresses the address of the
secondary's panel resolves to. When its bind answers on other addresses, for example because the
panel sits behind a proxy, open the server on the primary and enter them. When the address resolves
to nothing, the list says so and the problem `dns.secondary.unaddressed` is raised: open Add server,
choose the panel under Existing connection and enter the addresses.

Two panels that are linked already need no code: choose the other one under Existing connection of
Add server, on the primary first and then on the secondary.

The same by command, on the primary and the secondary as the user `keel`:

```
runuser -u keel -- keel ctl dns.secondary.add
runuser -u keel -- keel ctl dns.primary.add url=https://<primary>:1500 code=<code>
```

An installation of 0.6.0 or older on either side does not know these calls; pair it with
`dns.secondary.pair_code`, `peer.create`, `dns.secondary.create` and `dns.primary.create`.

The secondary learns of a new zone within seconds, or within a minute when the primary runs an older
version. The zones then appear in DNS, Zones, with the address of the primary's panel in the column
Source, and `dig @<secondary> <zone> SOA +norecurse` answers with the
flag `aa` and the serial of the primary. At your registrar, set the name servers of each domain to
the primary's name and the secondary's, with glue records when the names lie inside the domain.

To see whether it keeps up: on the primary, Secondary servers shows Last pull for each server, and
the problem `dns.secondary.unseen` or `dns.secondary.behind` is raised after ten or
fifteen minutes; on the secondary, a click on a zone opens its records with the serial on the
primary next to the serial here, and the problems `dns.replica.behind` and `dns.primary.failed` name a stuck primary. A
zone shows Name taken while a local zone or another primary's copy has its name, and
is served once that is gone.

Pressing Rotate key on the primary replaces the secret; the secondary takes it within a minute
and answers throughout. Deleting the server on the primary stops its transfers at once; take its
name out of DNS, Zones, Settings as well. The secondary does not lose anything by that: it keeps serving the
copies it holds until their `SOA` expires, and raises `dns.primary.failed`. Its administrator ends
the copy by deleting the primary on the secondary, which removes the zones, their files and the
include, or by deleting the link.

## Import from another panel

Keel takes over the DNS zones, the secondary zones and the users of a server that runs the older
panel installed in `/usr/local/mgr5`, both its hosting and its DNS edition. Sites, mail, databases
and FTP are not carried over in this release. The import only reads the old server; nothing there
is changed, stopped or left behind.

You need root on the old server over ssh and Python 3.6 or newer there. On Keel, enter the real
name servers in DNS, Zones, Settings first: every imported zone gets them, and the import refuses
`localhost`.

1. Open Import in the menu, press "Add archive" and download the reader `read-mgr5.py` there. The
   same file is in the release archive as `share/import/read-mgr5.py`.
2. Run the command the page shows, in the folder of the reader:

   ```
   ssh root@<old server> 'python3 - --parts users,dns' < read-mgr5.py > old.tar
   ```

   It prints what it found and the checksum of the archive. The line `INCOMPLETE` means that a part
   could not be read; the reason stands above it. The archive holds the zones and the logins of your
   customers but no passwords: keep it private and delete it when you are done.
3. Upload `old.tar`, or copy a large one to the Keel host and choose it from the list. Keel makes
   the folder when "Add archive" is opened for the first time, and the file has to belong to `keel`:

   ```
   install -o keel -g keel -m 0600 old.tar /var/lib/keel/import/
   ```

   Choose whether the users get new passwords. A user who owns a zone gets an account even when only
   DNS is carried over; choose "Do not create logins" to leave it without a login.
4. Read the plan. It names for every zone and user what will happen, and nothing is created before
   you press "Import". Something that is in the way, a zone that another account already has or a
   login that is taken, is skipped or renamed in the list. Records of a type Keel does not store are
   listed with their value and are not carried over.
5. Press "Import". The same list turns into the report. Then download the new passwords: they are
   given out once and deleted, and what nobody downloads is deleted after 7 days.

A second archive of the same server updates what the first one made: new records are added, vanished
ones deleted. What you changed in Keel by hand stays as you left it, and so do the login, password
and rights of a user. "Undo the import" deletes what the imports of that server created and nobody
changed since; a zone or an account that was changed stays, and the report says why.

### Switch the zones over

1. Import, then compare the answers of both servers. The script needs `dig` and is in the source
   tree of the release:

   ```
   hack/import-compare.sh --archive old.tar <old server> <keel host>
   ```

   It asks both servers for every name of the archive and prints what differs. The `SOA` and the
   `NS` records of the zone itself differ by design. Exit code 0 means equal.
2. A zone signed with DNSSEC on the old server: remove its `DS` record at the registrar and wait
   until its time to live has passed before you go on. Keel signs with new keys of its own.
3. Change the name servers at the registrar to those of Keel.
4. Keep the old server running, unchanged, for at least two days. If something changed there in the
   meantime, read it again and import once more.

## Components

Installation → Components lists the parts of the installation: Web server, Files, FTP server,
Databases, DNS, Mail server and Site backups. Only an administrator turns one off or on. A part
that is off is hidden from everyone, clients and resellers included, in the menu, on the home page
and in forms, and a call of a person or of an API token to it, `keel ctl` included, answers `403`
with `keel.error.component_off`. FTP server and Site backups need Web server: they go off with it
and come back with it, except one that was turned off by hand.

Under a part the list shows the programs it runs on: nginx and PHP, vsftpd, MariaDB and PostgreSQL,
BIND, Postfix and Dovecot, each with its state and version. A program that is not installed reads
`Not installed`; MariaDB and PostgreSQL then offer `Install`. Installed PHP leads to the page of its modules.
When the host agent does not answer, or is of a version before the software catalogue, the programs
are listed without a state. A part is turned off and on as a whole; of the programs MariaDB and
PostgreSQL have `Turn off` and `Turn on` of their own, described below. With one program selected, `Install`
opens the installation of a program that is not there and `Remove` removes one that is, after a question; both are
also in the menu of the row.
A program the panel cannot install or remove has neither. `Modules` in the menu of the row of PHP opens
the page of its modules. While its part is off or hidden, a program offers nothing.

Every part stops working when it is turned off, except Files, which has no service and only leaves the
screens. Turning a part on again brings everything back.

| Part | What Turn off does |
|---|---|
| Web server | stops nginx and every installed `php*-fpm`, and with them FTP server and Site backups; sites do not open and certificates are not renewed |
| Files | hides the file manager; it has no service, and the files stay |
| FTP server | stops `vsftpd`; open FTP sessions end and nobody signs in |
| Databases | stops `mariadb` and, when it is installed, PostgreSQL for clients, `postgresql@17-clients`; sites that use a database of this server show an error |
| DNS | stops `named`; the zones of this server are not answered here |
| Mail server | stops `postfix` and `dovecot`; mail is neither received nor read, and mailboxes are kept |
| Site backups | pauses the schedules; it has no service, and backups that exist are kept |

A service that is stopped this way is also taken out of the start of the server, so it stays stopped
after a reboot. Sites, accounts, passwords, files and settings are kept. While Web server is off, users
can still be suspended and resumed, and a user without sites can be deleted: the configuration is
written and checked, and the services start with it later. Turning Web server on starts every installed
`php*-fpm` and adds it to the start of the server, even a version an administrator had switched off by
hand before, and orders the certificates that came due at once. A scheduled backup missed in between is
not made up for, the next one runs by its schedule.

A service that did not stop or start leaves the state `Off, vsftpd is still running` or `On, vsftpd is
stopped`, the reason is in the log of the task, and the action can be repeated. The panel does not
watch the service afterwards: one that root starts by hand keeps running. Version 0.8.0-rc.2 only
hides a part, so after going back to it the services are started with `systemctl enable --now nginx
php8.4-fpm vsftpd mariadb postfix dovecot named`, with the PHP versions of the server and without what
is not installed. To hide the part and leave its services alone, tick `Only hide it` in the dialog of
Turn off, or pass `hide=true`:

```
runuser -u keel -- keel ctl keel.component.off ids='["hosting.ftp"]' hide=true
```

This is for a part that is on. Hiding a part that is already turned off changes nothing, its services
stay stopped; turn it on first.

If nginx on this server stands in front of the panel, Web server cannot be turned off, because the panel
would close with it. The panel takes this from `trusted_proxies` in its configuration: an entry that is
`127.0.0.1` or another loopback address, or exactly an address of this server. A wider network such as
`10.0.0.0/8` does not count. The dialog of `Turn off` then says so and only hides Web server, and nginx
keeps running. The same from the shell, where `hide=true` has to be given or the call is refused:

```
runuser -u keel -- keel ctl keel.component.off ids='["hosting.site"]' hide=true
```

Turning Databases off stops MariaDB and PostgreSQL for clients. The PostgreSQL that holds the data of
the panel keeps running, and so do databases on other servers. While it is off:

- sites that use a database of this server show an error, and databases on it that are not in the panel
  stop too;
- database servers added to the panel cannot be managed: their databases and users are not on the
  screens, and the panel neither checks these servers nor reports that one is down;
- scheduled backups of sites whose users have databases here are left out, a backup by hand and a
  restore of such a site are refused;
- the backup of the panel (`keel backup`) is made without the MariaDB databases of this server, and
  `sources/hosting_database.undumped/databases.json` in the archive names them. A restore of such an
  archive leaves these databases as they are on the server. One that the server does not have gets the
  state `error`, with the reason that the backup has no dump of it, when the part is turned on or
  within an hour while MariaDB runs; Retry creates it empty. If MariaDB is `failed` and not stopped, the
  backup fails: repair MariaDB first;
- a user can be suspended, and his database logins are locked as soon as their server runs again, or at
  once when it did not stop;
- an account with databases or database users here cannot be deleted; turn the part on first.

MariaDB can be turned off alone, in its own row or from the shell:

```
runuser -u keel -- keel ctl keel.component.off ids='["hosting.database:mariadb"]'
```

This is for a server whose databases live elsewhere. It stops `mariadb` and takes it out of the start of
the server. Databases stays in the menu, PostgreSQL for clients and other servers keep working, and
MariaDB leaves the list of database servers and the forms until it is turned on in the same row; the
forms propose the first other server that answered its last check. Its data and settings are kept. How it differs from turning Databases off:

- it is refused while the panel has a database or a database user on MariaDB, with the number of both:
  delete them first or turn off Databases as a whole. It is refused as well while MariaDB is being
  removed. Databases on this MariaDB that are not in the panel do not prevent it; they stop too, and
  the dialog says so when the panel has seen any;
- it cannot be only hidden, and nothing about the other servers changes: they are checked and
  measured as before;
- turning Databases on does not start a MariaDB that was turned off alone. Its row in Services says
  "MariaDB is turned off" and offers Turn on.

A call that names no server, such as `keel ctl hosting.database.create name=hp_alice_wp`, still means
MariaDB and is refused while it is off: add `server=<id>` of another server.

A version of the panel before this one does not know that MariaDB is off. After going back to it, the
row of Databases says that `mariadb` is stopped and Turn on starts it. After the update to a version that
knows, the row of MariaDB says "Off, mariadb is still running": the panel does not stop it by
itself. Press Turn off once more to stop it, or Turn on to keep it; when databases were made on it
meanwhile, Turn off is refused until they are deleted.

PostgreSQL for clients is turned off alone the same way, in its own row or from the shell:

```
runuser -u keel -- keel ctl keel.component.off ids='["hosting.database:postgresql"]'
```

It stops `postgresql@17-clients` and takes it out of the start of the server; its data and settings are
kept. The PostgreSQL that holds the data of the panel is another server and keeps running, and so do
MariaDB, Databases and the database servers added by their address. The server "PostgreSQL on this
server" leaves the list and the forms, and the panel neither checks it, sets a new password for it nor
reports that it is down. As with MariaDB, Turn off is refused while the panel has a database or a
database user there, turning Databases on does not start it, and while it is off PostgreSQL is neither
installed nor removed. A version of the panel before this one does not know that it is off: Turn on of
Databases there starts it. After the update to a version that knows, its row says "Off, PostgreSQL 17
is still running", and Turn off and Turn on do there what they do for MariaDB.

Turning Mail server off stops Postfix and Dovecot: mail is neither received nor read, and other
servers retry theirs for some days. Mail that sites send through `sendmail` waits in the queue; a site
that connects to port 25 of this server gets an error. If the panel sends its own mail through this
server, its notifications and password links stop too, and the dialog says so.

Turning DNS off stops BIND: the zones of this server and the copies of zones of other servers are not
answered here. The panel stops fetching zones from other servers and still gives them its own list.
Changes are written to the zone files and are served when the part is on again, and the zones of other
servers are fetched at once. If `/etc/resolv.conf` leads to this BIND, the server itself stops
resolving names; the dialog warns about it. Name another resolver there first. Secondary servers keep
answering with their copies but cannot update them, and zones added to this BIND outside the panel stop
too.

A part that is only hidden shows `Hidden`; Files is always of this kind, and so is a part turned off by
0.8.0-rc.2 or earlier. Hiding stops, deletes and uninstalls nothing. Data, configuration, packages and
services stay: sites are served, certificates renewed, scheduled backups made, zones replicated to
linked servers, and tasks already queued finish. When a service of a hidden part still runs, the screen
says so, and Turn off stops it.

A billing system gets no new orders for a part that is off, and what it sold before can still be
suspended, resumed and closed. One exception: closing a service deletes its account, and that is refused
while Databases is off and the account has databases or database users on this server. Turn Databases on
and close the service again. Problems about a part that is off are not reported: the open ones
close without a message and are raised again after it is turned on. A user who still has sites cannot
be deleted while Web server is off; turn it on and delete them first.

A part can be turned on from the shell as well:

```
runuser -u keel -- keel ctl keel.component.on ids='["hosting.site"]'
```

The ids are `hosting.site`, `hosting.file`, `hosting.ftp`, `hosting.database`, `dns`,
`hosting.mail` and `hosting.backup`, and `hosting.database:mariadb` and `hosting.database:postgresql`
for one database server alone;
`keel ctl keel.component.list` shows the state of each.

## PHP modules

The PHP page of KeelPanel is for administrators. It opens from the PHP row in Installation →
Components: press the number of modules, such as "6 modules", there. "Versions" shows the PHP
version of the server, its exact build and how many sites use it. The server carries that one
version; another one needs one more package source, which only root can allow.

"Modules of PHP" lists the modules the panel can install, with what each is for and a tick at the
ones that are there. Tick or untick them and press Save: only the difference is installed or
removed, in one task whose log shows what the installer does. **Unticking a module removes it at
once, without a further question**, and a site that needs it stops working. While the installer is
busy with other work, the page says so and refuses another change. When the modules changed while
the page was open, Save changes nothing and asks to reload it.

PHP restarts after the change, twice when modules are both removed and installed, so sites may
answer with errors for a moment. When the check of the configuration or the restart fails after a
change, correct the setting and restart PHP in Services (Server in the menu). A module that says
root has to add something to `/etc/keel/agent.yaml` is not allowed by the policy of this server:
root adds the named entry to the named list and restarts `keel-privileged.service`. Nothing is
installed while Web server is turned off or hidden.

## MariaDB

The installer of the panel puts MariaDB on the server. When the databases live elsewhere, it can be
removed, and installed again later, in the row of MariaDB in Components. An update of the panel does
neither by itself.

`Remove`, or `runuser -u keel -- keel ctl hosting.database.mariadb.remove id=local`, takes away the
program and the server "MariaDB on this server" from Databases → Servers. **The data in
`/var/lib/mysql` and the settings in `/etc/mysql` stay on the disk**: the panel never deletes them. The
removal is refused

- while a database or a database user of the panel is on this MariaDB;
- when the host agent finds other databases or accounts there. It names them: they are not in the panel,
  so save and drop them by hand first;
- while MariaDB or Databases is turned off, or MariaDB does not run: turn it on or start it first,
  since only a running server can say what it holds;
- when another package that needs MariaDB would be removed with it.

`Install`, or `runuser -u keel -- keel ctl hosting.database.mariadb.install php=true`, puts MariaDB back.
It listens on this machine only, port 3306, and starts with the data an earlier MariaDB left in
`/var/lib/mysql`. `php=true` adds the `mysql` module to PHP, which restarts once. The installation is
refused when another MySQL server is installed or port 3306 is taken. When MariaDB starts with old data
or settings that let others in from outside, it is stopped again and the error names what was found.

While MariaDB is not there, the forms propose another server, and a call that names no server is refused
with the advice to install MariaDB or to name one.

When an installation or a removal broke off, the row of MariaDB says what is there now. "Partly
installed" comes with both buttons: `Install` goes on or keeps the server, `Remove` clears what is left.
"Not installed" comes with `Install` alone. When it was a removal that broke off, the package is already
gone, and "MariaDB on this server" leaves the list of servers by itself within an hour. So does the
server of a MariaDB that root removed by hand, when the panel has nothing on it. When only the `mysql`
module is missing, MariaDB already works: add the module in the modules of PHP.

## PostgreSQL for clients

`Install` in the row of PostgreSQL in Components, or
`runuser -u keel -- keel ctl hosting.database.postgresql.install port=5433 php=true`, puts a second
PostgreSQL server on this machine for the databases of the clients. It has its own port and data
directory and listens on this machine only; the database of the panel keeps port 5432 and is not
touched. The form offers the first free port from 5433. `php=true` adds the `pgsql` module to PHP,
which restarts once. The system must offer the package `postgresql-17`, as Debian 13 does;
elsewhere the installation ends before it changes anything.

While the installation or the removal runs, that row says "being installed" or "being removed" and
offers neither. A removal asked for before an installation has ended does not touch what it made: it
ends with an error that says the server has changed.

When the installation fails, breaks off or is cancelled, run it again: the row of PostgreSQL in
Components says "Partly installed" and offers `Install`, which goes on from what is there and keeps the port
the server already has, and `Remove`, which clears what is left. When only the `pgsql` module is
missing, PostgreSQL already works and stands among the servers: add the module in the modules of PHP,
or run the `keel ctl` line above again.

An update of Keel may change what the panel writes into `pg_hba.conf` and `conf.d/keel-panel.conf`.
The same line on a ready server writes both files anew and reloads the server, which ends no session
and keeps the port and the databases; a change of the addresses it listens on takes effect when
`postgresql@17-clients` restarts. So keep nothing of your own in these two files: another file in
`conf.d` stays, a line added to `pg_hba.conf` does not.

The server then stands in Databases → Servers as "PostgreSQL on this server". The panel keeps its
address, login and password itself and sets a new password when the old one is refused. "Remove
PostgreSQL" there, or `Remove` in the row of PostgreSQL in Components, takes the server away once no
database and no database user of the panel is on it. While it is being removed it takes no new
databases. When a removal breaks off, `Remove` finishes it and `Install` keeps the server. Turn
Databases and PostgreSQL on before you remove PostgreSQL: while either is off the removal is refused.

When somebody has changed the files of this server so that the panel no longer knows it as its own,
the row in Components shows no state and says what is wrong, and the panel neither installs nor
removes it. Put right what the row names, or, when nothing on the server is needed any more, have
root delete it, and open Components again.

Site backups include these databases; see "Site backups" below.

When the form names a setting instead of the button, the policy of the host agent does not allow the
program: add it to that setting in `/etc/keel/agent.yaml` as root, restart
`keel-privileged.service` and open the form again. The setting `software.deny` is the other way round: it
forbids the programs it names, so take the program out of it.

Sites and clients connect with the directory of the socket, `/run/keel-panel-pg`, as the host, and
with the port. The clients of PostgreSQL take a directory there, PDO of PHP and `psql` among them:

```
pgsql:host=/run/keel-panel-pg;port=5433;dbname=shop
psql "host=/run/keel-panel-pg port=5433 dbname=shop user=shop"
```

The address is in Databases → Servers; the screens of the clients do not show it, so tell it to them.
TCP works too, at `127.0.0.1`, `::1` and `localhost` with the same port, but while the server is down
any user of this machine with a shell can listen there in its place and ask for passwords in clear
text. An application that has to use TCP sets `require_auth=scram-sha-256` in its connection string,
or `PGREQUIREAUTH=scram-sha-256` in its environment, with libpq 16 or newer; without it, it must not
use TCP. On a machine without IPv6, or when another program holds the port at `::1` or `127.0.0.1`,
the server starts at the other address and leaves a warning in its log.

The panel signs in as the role `keel`, through the socket only; over TCP the server refuses that role
with any password. The directory of the socket belongs to `keel-panel-pg` with the mode `0755`; when
others may write to it, the panel sets no password and says so. `systemd-tmpfiles --create keel-panel-pg.conf` as root
puts it right. The database of the panel stays in the server that was there
before, `17/main`, and the panel cannot stop or remove that one.

| What | Where |
|---|---|
| Service | `postgresql@17-clients` |
| Unix user, the superuser of this server | `keel-panel-pg`; it has no password and no shell |
| Data and configuration | `/var/lib/postgresql/17/clients`, `/etc/postgresql/17/clients` |
| Socket | `/run/keel-panel-pg` |
| Log | `/var/log/postgresql/postgresql-17-clients.log` |
| Files of the panel | `/etc/tmpfiles.d/keel-panel-pg.conf`, `/etc/systemd/system/postgresql@17-clients.service.d/keel-panel.conf`, `pg_hba.conf` and `conf.d/keel-panel.conf` in the configuration |

The panel reads the port from the line `port` of `/etc/postgresql/17/clients/postgresql.conf`; a port
set in another file, `conf.d` included, is not seen by the panel, which then cannot reach the server.
To get in as root, with that port:

```
runuser -u keel-panel-pg -- psql -h /run/keel-panel-pg -p 5433 -d postgres
```

The configuration belongs to root and only root may write to it: when an entry in it has another owner,
the panel shows PostgreSQL as unfinished, and installing again writes the configuration anew and keeps
the databases and the port. The time zone, ssl and the limits of connections and memory are then back
to what PostgreSQL starts with, so set your own again. Remove is refused for such a server: install
first, then remove.

Remove PostgreSQL works while the server runs and holds no databases and no roles of clients. It
leaves the packages and the user `keel-panel-pg`. To take everything back by hand, **with every
database of the clients**, run as root:

```
systemctl stop postgresql@17-clients
rm -f /var/spool/cron/crontabs/keel-panel-pg
pkill -KILL -U keel-panel-pg
userdel keel-panel-pg
rm -rf /etc/postgresql/17/clients /var/lib/postgresql/17/clients
rm -f /var/log/postgresql/postgresql-17-clients.log*
rm -f /etc/tmpfiles.d/keel-panel-pg.conf
rm -rf /etc/systemd/system/postgresql@17-clients.service.d /run/keel-panel-pg
systemctl daemon-reload
```

`pkill` finding nothing is fine; `userdel` must succeed before you delete the files, since it refuses
while a process of the user is left. Do not run `pg_dropcluster` while the user exists: it runs as
root and deletes whatever the files of that user point to.

`keel backup` holds the database of the panel and the MariaDB databases of the clients. It never holds
the databases of this PostgreSQL, whether Databases is on or off; site backups do.

## Site backups

A backup of a site holds its files, the databases of its hosting user and its mailboxes. Databases
are taken from this server: from MariaDB and, when PostgreSQL was installed from the panel, from its
cluster `17/clients`. Databases on other servers are not in the archive, and the log of the task
names them; see [Databases on another PostgreSQL server](#databases-on-another-postgresql-server).

One database that cannot be dumped, of MariaDB or of PostgreSQL, fails the whole backup: it is listed
as failed and leaves no archive, not even of the files, and the older archives stay. Its error names
the reason; put the database right or delete it, then back the site up again. Archives made before
PostgreSQL was supported restore as before.

A site whose directory is missing on the server, for example after a move to a new one, is not backed
up at all, its databases and mail included: the backup is listed as failed and the older ones stay.
Restoring a backup of the site brings the directory back; for a site that never had files, create the
directory. A directory that is there but empty is backed up.

A backup takes only the files that belong to the user of the site. Files of another user of the system,
for example of root after a site was moved with `rsync`, are left out, and so are messages in its
mailboxes that do not belong to the user of the mail, and links in the mailboxes. The backup is then
"Incomplete": the list says how many files are missing and names the first one, and the site needs
attention. When not one file of the site belongs to its user, no backup is made at all and it is listed as
failed. An incomplete backup can be restored, only without these files. The newest full backup stays
beside the incomplete ones, one more than the rule keeps, until the next full one is made.

Give the files of a site back to its user and back the site up again:

```
chown -R <user>: <directory>
```

A message, a path that begins with `Maildir`, goes back to `vmail` instead;
`find /var/lib/keel-panel-mail ! -user vmail` lists such messages with their mailboxes. A link in a
mailbox has to be deleted; `find /var/lib/keel-panel-mail -type l` lists them.

A file with a second name somewhere else on the disk changes its owner there too. Before `chown` list
such files with `find <directory> -type f ! -user <user> -links +1`, and delete those that do not belong
to the site.

A MariaDB database is restored by an account of that database alone, `keel.definer.<database>`, which
stays locked and owns its views, triggers, routines and events afterwards. The error of a restore that
stops says whether the database is unchanged or holds a part of the backup. In the second case it is a
mix of tables from the backup and tables from before; restore again once the reason is gone.

The restore stops before it touches the database when:

- a table in it has a foreign key to another database;
- the backup has functions or triggers and you turned on the binary log of MariaDB without
  `log_bin_trust_function_creators`;
- the restoring account cannot sign in. Check `password` in the option files of the client and
  `init_connect` on the server.

A view that uses another database stops the restore on the way, and so does a table whose foreign key to
another database only the backup has. Procedures, functions, triggers and events that use another database
come back, but they do not run until somebody with rights on both databases creates them again. The log of
the restore names those it finds. Procedures and functions with `SQL SECURITY INVOKER` run with the rights
of whoever calls them, so they work as before. On MariaDB before 11.3 the customer does not see the text of
procedures and functions after a restore, and `mariadb-dump --routines` of the customer fails; the backups
of the panel are not affected.

An update does not change the owners of what was restored before it. This lists the views, routines,
triggers and events of the databases with their owners:

```
mariadb -e "SELECT 'view' AS kind, TABLE_SCHEMA AS db, TABLE_NAME AS name, DEFINER AS owner FROM information_schema.VIEWS UNION ALL SELECT 'routine', ROUTINE_SCHEMA, ROUTINE_NAME, DEFINER FROM information_schema.ROUTINES UNION ALL SELECT 'trigger', TRIGGER_SCHEMA, TRIGGER_NAME, DEFINER FROM information_schema.TRIGGERS UNION ALL SELECT 'event', EVENT_SCHEMA, EVENT_NAME, DEFINER FROM information_schema.EVENTS"
```

Leave out what the databases `mysql` and `sys` hold. In a database of a site the owner is a login of that
site or `keel.definer.<database>`. When it is anybody else, take a new backup of the site and restore it
at once: what the database holds then belongs to its own account. A restore that was refused leaves the
owners as they were, so make the list again after the restore.

Restoring replaces a PostgreSQL database as a whole: tables made after the backup are gone, and open
connections to it are ended once, at the end. The site keeps using the present database until the
restored one is complete, so an error leaves that database as it was. An object only a superuser of
PostgreSQL can make, such as an extension that is not trusted, stops the restore with its name in the
log. A session that keeps the database locked for more than a minute stops it too; restore again when
that session has ended. A PostgreSQL database of the backup that is left alone, because it has been
deleted since or belongs to another role, is named in the log. So is a MariaDB database that the user
of the site no longer has or that is in error: press "Retry" at it first, then restore the site again.

The rights given in the panel on a PostgreSQL database come back with it. Rights the customer granted
or revoked with SQL inside the database do not; they only ever apply between logins of the same
account, and the customer gives them again.

A restore of a PostgreSQL database needs one and a half times its size and 1 GiB more on the volume
of the cluster, and a backup needs its size and 1 GiB more on the volume of
`/var/lib/keel-panel-dumps`. With less the task fails before it touches that database; a restore has
put back the files and the databases before it by then.

A dump or a restore of a database takes as long as the limits `mariadb` and `mariadb-dump` of the
section `timeouts` in `/etc/keel/agent.yaml` allow, an hour each as shipped; PostgreSQL uses
`mariadb-dump` for both, and so do packing and unpacking the archive of a site. The panel waits for
the answer. Raise `mariadb-dump` when a large site or database fails with a timeout.

Backups and restores of all sites run one after another. So that one of them does not hold the others
back, a PostgreSQL database gets 15 minutes and a second for every 2 MiB of its size, at most the
limit: 20 GiB get three hours, once the limit allows as much. A database that is not done by then fails
the task, and the error says how long it got. A small database that takes longer usually has an index,
a constraint or a materialized view that waits for something.

What changes while a backup or a restore runs stays changed. A backup deleted in that time leaves no
archive. A restore leaves out a database that was deleted, stops when the site was deleted, and gives
the logins of a PostgreSQL database the rights the panel holds when it is done. When the panel stops
while a backup is being made, the backup shows an error after the start and is made again by hand, and
so it does within an hour when the database of the panel was away as the backup ended; a
restore cut that way shows as interrupted in the list of tasks, may have put back only some of the
files and databases, and is started again.

The backup of the installation, `keel backup`, does not hold the PostgreSQL databases of the clients.

## A storage for copies

Copies that lie only on this server are lost together with it. The panel can be connected to an S3
storage in another place and sends there the backups of sites and the scheduled copies of the panel
itself (see "Copies of the panel on a schedule" below). A backup of the panel made by hand stays on this
server, so copy such an archive off the host yourself. An administrator opens the storages from the menu,
or at `/f/backup.storage.list` of the panel.

Prepare at the provider of the storage:

- a bucket for the copies alone, closed to the public;
- a key for this bucket alone, not the main key of your account, with these rights:

| Right | What for |
|---|---|
| `s3:ListBucket` | to see which copies are there |
| `s3:PutObject` | to send copies |
| `s3:GetObject` | to bring a copy back |
| `s3:AbortMultipartUpload` | to clean up after a large copy that was broken off |
| `s3:DeleteObject` | to delete old copies |

Press "Connect a storage" and enter the address, the bucket and the two parts of the key. Leave the
region and the address of the bucket as they are, the panel finds them out. "Check and connect" writes
a small file, reads it, tries an upload in parts and deletes the file again. The storage is saved only
when all of that but the deletion works. Without `s3:DeleteObject` it is saved with a warning, because
old copies would then stay and fill it.

The list shows for each storage how much its copies take, next to the limit if it has one, how many
copies are stored there and when the last one was written. A copy that is being sent or waits to be
removed takes room too. The row of this server counts the backups of the panel, of the sites and of
the databases whose files are here.

The address needs `https` with a certificate from a known authority. `http` is accepted only for a
storage in your own network. The archive classes `GLACIER` and `DEEP_ARCHIVE` are refused, since a
file comes back from them only after hours.

The secret key is kept sealed and is never shown again. When you change the address, the bucket or the
access key, enter it again: the panel does not send a kept secret to a new place. "Check the
connection" in the menu of a row shows each step and what is wrong with it. "Disconnect" forgets the
address and the keys and leaves the files in the bucket. After that only the password opens the
encrypted copies there, so change it first if you forgot it.

### Which sites are copied

One rule covers all sites. An administrator sets it in "Backups", "Rules"; a site can have a rule of its
own there. The same can be done with a command. This one makes a backup of every site at 3 at night,
keeps the 3 newest on this server and the 14 newest in the storage; the `id` of the storage is in the
answer of `keel ctl backup.storage.list`:

```
runuser -u keel -- keel ctl hosting.backup.rule.edit enabled=true schedule="0 3 * * *" keepLocal=3 keepRemote=14 storage=<id>
```

`keel ctl hosting.backup.rule.get` shows the rule. A site with a schedule of its own keeps its time and
its number of copies on the server. With `keepLocal=0` a backup leaves this server within an hour after
it has arrived in the storage. While the storage does not answer, at most two extra backups of a site
wait here. When a third one comes, the oldest of them is deleted and the panel shows a problem. With
`keepRemote=0` nothing more is sent, and the copies in the storage stay. Backups made before the rule
named the storage are not sent there. Turning the rule off deletes nothing; old backups go only after a
new one was made. A smaller `keepRemote` counts from the first new backup that has arrived in the
storage, a larger one at once.

A backup that is only in the storage is restored and downloaded like any other: the panel fetches it by
itself, and the question before a restore names its size. For a restore the disk with
`/var/lib/keel-panel-transfer` needs room for two archives of this size and 1 GiB more, and the disk with
`/var/lib/keel-panel-backups` for one archive and 1 GiB. With less the restore fails and the site stays as
it was. Other backups and restores wait meanwhile.

Every restore also leaves 1 GiB free on the disks it writes the files, the dumps and the letters to. When
that much would not stay, it ends with an error halfway, and what was written by then stays. Free some room
and restore the backup again.

When the storage does not give the copy, the task of a restore that you started yourself as an
administrator names the reason. A task that a client started says only that the copy could not be
fetched, to you as well; the reason is then in the log of the panel:

```
journalctl -u keel | grep "could not be brought back from its storage"
```

Once a storage is disconnected, the panel knows its copies no more; fetch the file from the bucket then
and open it as described below.

When a site is deleted, its copies stay in the storage for 30 days. When you disconnect the storage, the
question names the rule and the sites that send copies there. They send none after that and keep at least
one copy on this server.

### Databases on another PostgreSQL server

The panel can copy the databases of a PostgreSQL server that is connected to it over the network. Each
server has a rule of its own, and it is off until you turn it on. An administrator sets it in "Backups",
"Rules", in the row "Databases on" with the name of the server. The form lists the databases, says which of
them the panel cannot read and shows the commands for the other server. It also says how much the databases
take and how much is free on the disk of this server, and warns about databases it has no command for, about
databases whose rights were not checked and about a saved storage that has no password. While a storage that
works has a password, the form of a new rule has the first of them by name chosen and keeps 1 copy of each
database on this server instead of 3. The copies are listed in "Backups", "Copies". The same can be done
with commands; the `id` of the server is in the answer of `keel ctl hosting.database.server.list`.

This server needs `pg_dump` that is not older than the other server:

```
apt install postgresql-client
```

First ask what the login of the panel can read there:

```
runuser -u keel -- keel ctl hosting.backup.database.check server=<id>
```

A database with the state `closed` cannot be copied whole, so the panel does not copy it. `unchecked`
means that the check did not get to it in time or that it answered with an error; `reason` says which.
Check again, or put right what the error names. The answer holds the `commands` that open the closed
databases. Run them on the other server as its administrator. Look at `beyondReading` first: where it is
`true`, the command gives the login of the panel more than reading. `BYPASSRLS` takes it past the row-level
security of every database there. `GRANT <owner>` is about large objects and can stand there for a database
that is `readable` already. It lets the login write, change and delete all that owner has, so it is not
required: try a copy first, and run the command only when the copy fails on a large object. The panel
never asks for a superuser.

Then turn the rule on. This one copies every database of the server at 1 at night and keeps the 3 newest
copies of each on this server and the 30 newest in the storage:

```
runuser -u keel -- keel ctl hosting.backup.database.rule.edit server=<id> enabled=true every=day at=01:00 which=all keepLocal=3 keepRemote=30 storage=<id of the storage>
```

A database made later is copied without a change of the rule. To copy only some of them, give their names:

```
runuser -u keel -- keel ctl hosting.backup.database.rule.edit server=<id> enabled=true every=day at=01:00 which=chosen databases='[{"database":"shop","copy":true},{"database":"wiki","copy":true}]' keepLocal=3
```

Each command writes the whole rule anew, so without `storage` the new copies stay on this server. The
other two show the rule and start its copies now:

```
runuser -u keel -- keel ctl hosting.backup.database.rule.get server=<id>
runuser -u keel -- keel ctl hosting.backup.database.rule.run server=<id>
```

When the server does not answer, the rule shows an `error`, the panel raises a problem and tries again
every hour. `keel ctl hosting.backup.database.list` shows the copies and why one failed. They lie in
`/var/lib/keel/backups/databases`, in the custom format of `pg_dump`. When you remove the server from the
panel, its rule goes and the copies stay.

#### Bring a database back

Open "Backups", "Copies", choose the database and press "Restore" at the copy, or run:

```
runuser -u keel -- keel ctl hosting.backup.database.restore id=<id of the copy>
```

The present database does not change. The panel makes a new one beside it, `shop_restored_20261226` for a copy
of `shop` made on 26 December 2026, and puts the data into it. When the task ends, the list of copies of that
database shows the new name and the commands you need next. The new database belongs to no client and takes
nothing from anybody's limits. You find it among the databases without an owner of that server. A rule that
copies all databases copies it too.

Before you start:

- This server needs `pg_restore` that is not older than the server the copy was made on. It is in the same
  package as `pg_dump`. The other server may not be older than that one either.
- The login of the panel must be allowed to make databases and logins there. When it is not, the panel shows
  the command: `ALTER ROLE "<login of the panel>" CREATEDB CREATEROLE;`.
- The panel makes a temporary login `keel_restore_...` for each return. When `pg_hba.conf` of the other
  server names each login it lets in, the return stops and the error holds the line to add. Reload the
  settings there and press "Restore" again.
- Check the free space on the other server. The panel cannot see it. The new database needs about as much as
  the former one, and when the disk is full, every database of that server stops.

When the copy needs extensions only a superuser can create, the return waits. The commands stand above the
list of copies. Run them on the other server as its administrator and press "Restore" at the same copy again.
When the copy does not arrive from the storage or `pg_hba.conf` does not let the temporary login in, the return
goes on waiting and the extensions stay. After any later failure, or when you cancel the task once the copy has
arrived, the panel removes the database, and the extensions have to be created again. After 7 days the panel
removes the empty database and you start anew.

Check the data in the new database, then move the application to it:

1. Stop the application.
2. Run the commands the panel shows. They let the login of the application work in the new database as before.
   The last one ends the sessions still open in it, so run it right before the application starts.
3. Change the name of the database in the settings of the application and start it.

Or keep the name in the application and let the administrator of the other server rename the databases while
the application is stopped. Run the commands of the panel first: they name the new database as it is called
before the renaming, and what they give moves with it.

```
ALTER DATABASE shop RENAME TO shop_before;
ALTER DATABASE shop_restored_20261226 RENAME TO shop;
```

The owner of the renamed database stays
`shop_restored_20261226_owner`; do not remove that role. The panel still knows a database it had given to a
client by its former name, so do not rename such a database: give the new one to the client in the panel.

What a copy does not hold: the logins and their passwords, the rights given to them, and the settings of the
database itself. Objects only a superuser may create do not come back either, and the panel names them. Such a
copy can be put back by hand. Fetch its file with "Download", let the administrator of the other server create
a database, and run as a superuser:

```
pg_restore --no-owner --no-privileges --dbname=<new database> <file of the copy>
```

A copy runs code of its database while it is put back, so do that by hand only with a copy you trust.

Copies made before this version do not say the locale of their database. The panel takes it from the present
database, and when that is gone, from the server.

When a return fails or is cancelled, the panel removes the unfinished database. If the server does not answer
then, the panel tries again every hour and says so above the list. It never removes a database that came back
whole.

### Sites after a move to another server

When the server was lost and a copy of the panel was brought back on a new one, the backups of the sites
that copy knows are in the list again, those in the storage among them. The new server takes a backup the
old one made, as long as the file is the one the panel recorded, and the journal of the task says that
another server made it.

A restore brings back the files, the mail and what is in the databases. It makes neither the user of the
site nor the databases: [The hosting after that](#the-hosting-after-that) says how they get onto the new
server first. A database that the list of databases shows in error is left out. One that the list shows as
active but the server does not have ends the restore with an error, when the files are back already.

**Do not delete a site in the panel to make it again**: its backups are deleted together with it.

What else can stop the restore of a database is said under [Site backups](#site-backups). Events of
MariaDB run only while its event scheduler is on, as on the old server. The restore of a backup another
server made ends with an error when the backup holds more than 5 million files and directories, letters
included, or a link among the letters. What was written by then stays.

### The password for the copies

The panel encrypts the copies on this server before it sends them, unless you turn "Encrypt the
copies" off. Without encryption everyone with access to the bucket can read them. The password is set
while you connect the storage, or later: open the storage in "Backups", "Storages", turn "Encrypt the
copies" on and give the password. The storage and the rules that send to it stay as they are; copies sent
before that stay unencrypted in the bucket. The password has at least 12 characters and no space at the
beginning or the end. Keep it somewhere else than on this server and confirm that you did.

- **The panel does not keep the password.** It keeps the key that the password protects, so this server
  opens the copies by itself. After a reinstall, or on another server, the password is needed.
- **The key file** is that key under your password. It lies in the bucket twice, in the folder
  `v1/keys`, and "Download the key file" in the menu of a row gives you one more. Keep it with your
  papers: it helps when the files in the bucket are lost, and without the password it opens nothing.
  After every change of the password download it again, the earlier file still asks for the earlier
  password.
- **A change of the password** covers all copies in the storage: the new password opens the earlier ones
  too, and nothing is sent again.
- **A forgotten password.** Nobody can bring it back. While this server lives, press "Change the
  password": the old one is not asked. When the server is gone too, or the storage is disconnected, the
  copies are lost.
- **When strangers learned the password**, choose "Strangers learned it". New copies go under a new
  key. A stranger may have kept the earlier key file and can read the earlier copies with it, so delete
  them in the bucket if they must not be read, and change the access key at the provider. "Just change
  it" is not enough here, because the new copies would stay under the same key. From then on
  `v1/keys` holds the files of several keys. A copy opens with the file of the key it was made under,
  and the last password fits them all.

A copy opens without Keel too, with the utility [`age`](https://age-encryption.org). It asks for the
password of the key file:

```
age -d -i keel-copies-<id>.age copy.age > copy
```

## Copies of the panel on a schedule

The panel can take a copy of itself at a set time and send it to a storage with a password. It is set
on the screen Settings, Panel backups, behind the button Schedule. The list there says above the copies
what the schedule does, warns when it is off or its last copy failed, and names why a copy did not reach
the storage. When a storage is chosen, the form also shows the command that brings the copy back on a
new server, see [When the server is gone](#when-the-server-is-gone). The same from the command line, as root:

```
runuser -u keel -- keel ctl backup.schedule.edit enabled=true schedule='0 2 * * *' keepLocal=3 storage=<id> keepRemote=30
runuser -u keel -- keel ctl backup.schedule.run
runuser -u keel -- keel ctl backup.list
```

- `schedule` is minute, hour, day, month and weekday in UTC. The screen asks how often and at what hour
  instead, and the command takes that too: `every=day at=02:00`. The panel looks once an hour, so the copy
  starts within an hour after that time. When the server was off, one copy is made for all it missed.
- `keepLocal` is how many copies stay on this server and `keepRemote` how many in the storage. Without
  `storage` the copies stay here only. `backup.schedule.storages` lists the storages that fit: the copy
  holds the keys of the panel, so it goes only to a storage with a password.
- **What is in it.** The database and the settings of the panel, but neither the databases of the
  customers nor their letters: take those from the backups of the sites. `customerData=true` takes the
  MariaDB databases and the letters along, and the copy grows by their size. A restore does not load them:
  they stay in the archive for you to take out by hand.
- **The secret key** of the panel is in a copy that goes to a storage, sealed. The text of the opened key
  file of the storage opens it. Restore with the flag `--with-secret-key`: without it the command looks
  neither at the key in the archive nor at `KEEL_BACKUP_PASSPHRASE`. A copy taken without a storage has
  no secret key. `keel backup fetch` does the opening for you, see
  [When the server is gone](#when-the-server-is-gone). By hand, with the service stopped:

  ```
  KEEL_BACKUP_PASSPHRASE="$(age -d keel-copies-<id>.age)" runuser -u keel -- keel restore <archive> --with-secret-key
  ```

- **What a restore replaces.** An archive of an older version is brought to the version that runs, as an
  update would. The present database stays as it is until the archive is loaded whole, so a restore that
  fails on the way changes nothing, and the disk holds both for that time. Then the schema `keel` of the
  database is replaced: a table of your own in it is gone, and so are the rights you gave other roles on
  it. Keep your own tables in another schema and give the rights again.
- **After a restore** the accounts, sites and mailboxes are in the panel, the mailboxes are empty, and a
  MariaDB database this server does not have gets the state `error`.
- **When a storage is disconnected**, the schedule keeps its copies on this server only, at least one.
- **When a copy fails or does not arrive**, it stands among the problems of the panel until the next one
  is good. While the storage does not answer, no more than two copies stay here beyond `keepLocal`.
  A copy you stop yourself is no problem.
- **A copy back.** The screen Panel backups downloads, restores and deletes the copies, also those that are only
  in a storage. A restore fetches such a copy to this server first and needs twice its size and 1 GiB more
  free on the disk. It takes effect at the next start of the service. When it fails there, it is not
  tried again: the panel starts, and its dashboard and the notifications of the administrators name the
  reason and say which database serves, the previous one or that of the copy. In the second case files
  of the copy are missing; remove the reason and start the restore again. `journalctl -u keel` holds the
  whole error. A restore with `keel restore` that fails is told the same way. To put the problem away
  without another restore, run `rm /var/lib/keel/restore.unfinished` as root. A deletion takes the copy
  from this server and from the storage.
- The schedule never sends or removes archives you make yourself. An archive that waits for its restore
  at the next start is not removed either, and cannot be deleted.

### Back to version 0.6.2 with a copy of it

`keel update rollback` returns to the previous version and keeps the data. When you want the data of a
copy that 0.6.2 made as well, and not only the version, remove the schema of the newer version first:
0.6.2 loads its copy only into its own tables. Take a copy before the rollback, with the newer version
still running; that version restores it when you change your mind.

```
runuser -u keel -- keel backup --with-secret-key
```

After the rollback, as root:

```
systemctl stop keel.service
runuser -u keel -- psql -d keel -c 'DROP SCHEMA keel CASCADE'
runuser -u keel -- keel restore <archive of 0.6.2> --with-secret-key
systemctl start keel.service
```

Leave `--with-secret-key` out when the archive carries no secret key. With a database on another server
give `psql` the address from `/etc/keel/config.yaml`.

### Files a backup leaves out

A backup of the panel runs without root and leaves out the files of `/etc/keel` that only root may read.
The backup itself is whole and good: `keel backup`, `keel backup inspect`, the log of the task and `keel
restore` name every such file in a warning. Keep a copy of them yourself, as root and apart from the
backups.

`/etc/keel/mail-keys.key` is always among them. It seals the keys that sign the mail of your domains, and
the backup holds only the sealed keys. A restore on the same server finds the file in its place. On another
server the domain keys are made anew without it, so the DNS records of your mail domains change. To keep
the keys and the records, carry the file over as root before the panel starts there with the restored data,
in place of the one the new server may have made for itself. Once the panel has started without it, the
domains get new keys, and the file does not bring the old ones back by itself:

```
scp -p root@old-server:/etc/keel/mail-keys.key /etc/keel/mail-keys.key
chown root:root /etc/keel/mail-keys.key
chmod 0600 /etc/keel/mail-keys.key
```

Versions up to 0.8.0-rc.81 stopped every backup at this file with "Permission denied". After the update
backups work again without anything to set up.

## When the server is gone

The scheduled copies of the panel in the storage bring the panel back on another server. You need the
address of the storage, the bucket and the folder, the two parts of the access key and the password of
the copies. The databases, letters and files of the customers are in the backups of their sites.

1. Turn the old server off, or make sure that it stays off. Two servers with the same installation send to
   the same place in the storage and delete the copies of each other.
2. Install Keel on the new server with the same products, in the version of the old one or a newer one.
   Neither an account nor a storage has to be set up there.
3. Fetch the newest copy. The command asks for what it is not told, and shows neither the key nor the
   password while you type:

   ```
   runuser -u keel -- keel backup fetch --url https://s3.example.com --bucket copies --folder server1
   ```

   It works without the database and the service and changes nothing in the storage. The archive gets into
   `/var/lib/keel/backups/`, and beside it lies a file with `.passphrase` at the end that holds the
   passphrase of the secret key. Whoever has this file can also read the copies in the storage.
4. Run the commands it prints at the end, as root and in this order:

   ```
   systemctl stop keel.service
   runuser -u keel -- keel restore <archive> --with-secret-key --passphrase-file <archive>.passphrase
   rm <archive>.passphrase
   systemctl start keel.service
   ```

   When `keel restore` names a tree with `agent.yaml`, copy that file to `/etc/keel` as root and restart
   `keel-privileged.service` before the start. It also names the files the copy does not have. If you still
   have `/etc/keel/mail-keys.key` of the old server, put it in place before the start as well, or the DNS
   records of your mail domains change: [Files a backup leaves out](#files-a-backup-leaves-out).

### The hosting after that

The panel now knows its users, sites, databases and mailboxes, but the new server has none of them yet.
Bring them back in this order:

1. In "Backups", "Rules", turn off the rule and the schedules of the sites until the last site is back.
2. Install the versions of PHP the sites use and point the domains to the new server.
3. In the list of the hosting users press "Retry" at each one with the error "This user is not on this
   server". The panel creates the account with an empty home. When the home is there already, for example
   because you copied the files over, move that directory aside and press "Retry" again. When the name is
   taken by another account, read on under [Run it](#run-it) before you change anything. Then restart the
   panel with `systemctl restart keel.service`: without that a site may wait for its server block up to an
   hour.
4. In "Databases" press "Retry" at each MariaDB database in error, then at each user of these databases in
   error, and leave the password of the user empty: it comes back with its former password and its rights.
   Databases and users get the error within an hour after the start. The databases are empty until their
   site is restored. When the panel says that the backup does not carry the password, type a new one, or
   the one from the settings of the site once the site is restored. A user the panel took over does not
   come back this way: create it on the server by hand, with its rights.
5. If customers had PostgreSQL databases on the lost server, install PostgreSQL in Components. The task ends
   with an error that says PostgreSQL was created anew, and the server for clients runs. Now delete the
   former PostgreSQL databases and their users in the panel, install once more, and create both under the
   same names for the same hosting users. Release a database or a user the panel took over instead of
   deleting it.
6. If customers had mail or FTP, install both in Components. The mailboxes and the FTP logins come back by
   themselves, with their passwords, once the hosting user is there. One that stays in error says why.
   Mail domains get new DKIM keys, since the old ones open on the lost server alone. The panel puts the new
   record into a zone it holds; for a zone elsewhere copy it from the check of the mail domain.
7. In "Backups" restore the newest backup of each site. A backup of a site holds all databases of its user, so
   with several sites of one user begin with the oldest of these backups and end with the newest: the
   databases stay as the last one has them.
8. The settings of a restored site hold the name and the password of its database user. A PostgreSQL user is
   there since step 5: give it that password.
9. Until its certificate is there a site opens over plain http. The panel orders the certificates of Let's
   Encrypt again by itself once the domain points here; "Renew now" orders one at once. Upload your own
   certificates again: the panel shows them in error.
10. Look at each site, then turn the rule and the schedules on again.

Not everything comes back:

- files of a user outside the directory of the site, SSH keys among them, and personal crontabs;
- the password of a PostgreSQL user that stands in no settings: give the user a new one;
- the keys of certificates you uploaded;
- letters of a domain without a site, and sites that have no backup;
- backups of sites made after the copy of the panel: the list does not show them, though they are in the
  bucket. Schedule the copy of the panel after the backups of the sites.

### Other ways to call `keel backup fetch`

- `--list` shows the copies: the time, the server, the version of Keel, the size, whether the data of
  customers is in it, the key and the id. Copies with the same number of the key are under one key. A copy that
  cannot be read is shown with the reason, and the others stay usable. `--id <id>` fetches one of them.
- **After a new key**, that is, after "Strangers learned it", choose the copy yourself with `--id` as long as copies
  under both keys lie in the storage. The command then lists them and fetches nothing. A stranger with the
  earlier key file, its password and access to the bucket can put a copy of his own there and give it any time, so the
  latest time does not prove that a copy is yours. Take one you know: made after the change, at the time of
  your schedule, under the same key as the others of those days. The command also leaves the choice to
  you when a copy is left out because of its key, the password or its signature. It cannot notice
  one thing: when the new key and all copies under it were deleted, it sees only the earlier ones and takes
  the newest of them. Look at its time and compare it with your schedule before you restore it.
- When several servers send to one folder, `--server` with the name or the id of the installation is always
  needed: without it the command names the servers, also one that has nothing readable there, and
  fetches nothing.
- When there are too many servers, copies or keys to go through, name the server with `--server` and the id of
  its installation, or the copy with `--id`. Both are in the names in the bucket:
  `v1/<installation>/panel/<id>.age`. Over 200 servers only `--server` helps.
- `--out` and `--passphrase-file` name other places for the two files. Nothing is ever overwritten.
- `--region` is needed only when the storage does not tell its region, and `--ca <file>` for a storage whose
  certificate comes from an authority of your own.
- Without a terminal the address, the bucket and the folder have to be given, and the secrets come from
  `KEEL_STORAGE_ACCESS_KEY`, `KEEL_STORAGE_SECRET_KEY` and `KEEL_STORAGE_PASSWORD`. They are not taken as
  arguments, because others on the server can see those.

The disk needs room for two archives and 1 GiB more. A copy made by a newer version of Keel is refused
before it is fetched: update Keel on the new server first.

## Run it

| Task | How |
|---|---|
| See the health of the host | the screen Health, or `keel doctor` |
| Take a backup | `runuser -u keel -- keel backup`; add `--with-secret-key` to include the data key, sealed under a passphrase from `KEEL_BACKUP_PASSPHRASE`; before a move to another server run `runuser -u keel -- keel ctl backup.schedule.run` with a storage in the schedule instead and restore that copy with `--with-secret-key`: only it carries both the current passwords of the MariaDB users and the key that opens them |
| Restore a backup | stop the service, `runuser -u keel -- keel restore <archive>`, with `--with-secret-key` when the archive has the key, whose passphrase comes from `--passphrase-file`, `KEEL_BACKUP_PASSPHRASE` or the terminal, copy `agent.yaml` from the tree the command names to `/etc/keel` as root, restart `keel-privileged.service`, start the service; the archive is checked against the binary first |
| Bring the panel back on another server | `runuser -u keel -- keel backup fetch`, see [When the server is gone](#when-the-server-is-gone) |
| Update | the screen Updates, or `keel update check` and `keel update apply --wait`; `keel update rollback` returns to the previous version |
| See where updates come from | "Channel" on the screen Updates, or `keel ctl settings.get key=update.channel --out table`; the installer sets it to the channel it installed from |
| Change the update channel | Settings, General, Parameters, the row `update.channel`, "Change", or `keel ctl settings.set key=update.channel value=beta`; the value is `stable` or `beta` |
| Change what is enabled | `keel product list`, `keel product enable <id>`, `keel product disable <id>` |
| Collect what support needs | `keel support-bundle`; secrets are redacted |
| Reset a password | `read -rs NEW`, type it, then `keel ctl auth.password.set principal=<id> password="$NEW"`; written straight into the command it stays in the shell history |

After a restore the panel compares its hosting users with the accounts of the server, and a user the
server does not have gets the error "This user is not on this server": press "Retry" at each of them,
then restore the backups of their sites. A user whose account has another home than the panel recorded
is in error too: "Retry" names both homes to an administrator. If it is the account of this user, do
not remove it: put its home back with the `usermod` command of that message and press "Retry" again.
If it belongs to somebody else, leave it alone. Download the backups of the sites of this user first: they
are deleted together with the sites. Then delete the sites and the databases of the user in the panel, and
the user, which touches nothing of that account, and create the user under another name. A deleted database
is gone from the server with its data, so copy what you need first.

Run these commands as root. The control socket admits the unix user `keel` and no other, root included,
so `keel ctl`, `keel update`, `keel product`, `keel doctor` and `keel support-bundle` change from root
to that user themselves, also while the service is stopped; `keel backup` and `keel restore` need
`runuser -u keel --` in front of them. The path of `keel support-bundle --out <path>` has to be in a
directory `keel` may write to.

Backups stay in `/var/lib/keel/backups/` until you copy them off the host.
Keel removes the archives of `keel backup` only when you delete them, and those of the schedule by its numbers. The copies of the database it takes itself before
an update and before a restart it also removes itself, each kind on its own: the newest copy of the
version just updated from or restarted stays, and the newest one of each of the two highest of the
other versions.
An update drains the task queue, takes a dump of the database, hands the new version to the root
unit and keeps the previous version for a rollback. It reads only a head of the release channel
that is signed and has not expired. After an update three versions stay on the host: the current
one, the previous one and the newest of the others. Older versions do
not stay, and an update never returns to a version older than the previous one.

After an update the panel writes the files `keel-panel-*.conf` of the sites anew, for nginx and php-fpm.
Lines added to them by hand are not kept: before the update move them into the configuration of the site
or into a template of your own. A `panel/nginx-site.conf.j2` of your own under `/etc/keel/templates` stays
in force, so compare it with the one of the new version and bring it up to date. Only a site on https
whose certificate the panel does not hold keeps its file, until you upload that certificate to the panel.

A site with a certificate sends http to https by itself. To keep a site open over http as well, for one
when a firewall closes port 443, add `set $keel_to_https off;` to the configuration of the site.

nginx opens a site through a link only when the owner of the link owns its target: a site whose directory
is reached through a link made by root answers 403 or 404 until the link is made again as the hosting
user, with `runuser -u <user> -- ln -sfn <target> <link>`. The panel names such sites, except those in a
home that is closed to the panel itself: for them there is only a line in the log.

## When something is wrong

| Symptom | Look at |
|---|---|
| The panel does not open | `systemctl status keel`, `journalctl -u keel -f`, `curl -sS --cacert /var/lib/keel/tls/cert.pem https://127.0.0.1:1500/readyz` |
| A zone is in `error` | the problem `dns.zone.failed` and the tool's output on the zone; the previous zone file is still served |
| A host operation fails with a timeout | the limits in `/etc/keel/agent.yaml`, section `timeouts`; "The host agent" of the manual |
| A package operation is refused | the allowlist, section `packages` of `/etc/keel/agent.yaml` |
| PostgreSQL for clients does not start | `systemctl status postgresql@17-clients`, `/var/log/postgresql/postgresql-17-clients.log`; `disabled` in its `start.conf` means it was turned off in the panel |
| The update says the channel is older than the running version | the installation runs a version from `beta` and reads `stable`: change the update channel as in "Run it", or wait until `stable` passes it |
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
keel backup fetch --help
keel restore --help
keel update --help
keel support-bundle --help
keel ctl --help
```

## What is not in this release

The plugin host and the cluster of nodes are not built into the release binary. Peers are a beta.
The import from another panel carries DNS and users, not sites, mail, databases and FTP.
The FTP directory of a hosting user is confined by its name, not by a root-owned jail. The full
list of what is left to later milestones is at the end of the manual and in
[docs/plan.md](../plan.md).

## Where the detail is

- [assistants.md](assistants.md): letting an assistant that speaks MCP connect, its token, its
  rights and their risks, limits and revoking.
- [sign-in-methods.md](sign-in-methods.md): sign-in through outside services and passkeys, what to
  enter at each provider, letting someone go and a taken-over login.
- [deploy/README.md](../../deploy/README.md): the installer's flags, the processes and who runs
  them, the host agent and its policy, KeelDNS, KeelPanel, licenses, updates, backups, diagnostics,
  uninstalling.
- [docs/design/09-operations.md](../design/09-operations.md): the design of the operator plane and
  the release channel.
- [docs/design/06-host.md](../design/06-host.md): the boundary between the service and the root
  process.
