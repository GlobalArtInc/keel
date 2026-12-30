<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/logo-dark.svg">
    <img src="docs/images/logo-light.svg" alt="Keel" height="60">
  </picture>
</p>

<h3 align="center">One panel for your servers: hosting, DNS, containers and Kubernetes</h3>

<p align="center">
  <img src="https://img.shields.io/badge/status-in%20development-d97706" alt="In development">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3a69e4" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/Debian-13-3a69e4" alt="Debian 13">
  <img src="https://img.shields.io/badge/x86__64-3a69e4" alt="x86_64">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> &nbsp;|&nbsp;
  <a href="docs/operator/README.md">Operator's guide</a> &nbsp;|&nbsp;
  <a href="docs/design/01-overview.md">Design</a> &nbsp;|&nbsp;
  <a href="docs/development/README.md">Development</a>
</p>

> [!WARNING]
> **Keel is still in development and is not ready for servers you depend on.** Some parts are
> unfinished, there are errors we have not found yet, and screens, settings and the API change from
> one release to the next. Try it on a spare server, keep backups outside of it, and
> [open an issue](https://github.com/GlobalArtInc/keel/issues) when something breaks.

<p align="center">
  <img src="docs/images/home.webp" alt="The home page of Keel: shortcuts, counters, a chart of server load, tasks and problems">
</p>

Keel is a self-hosted control panel. It is one program on your own server: turn on the products you
need and leave out the rest. It is free and open source under the MIT license, with no paid editions
and no license keys.

- **One file to install.** The server, the web interface and the command line are the same binary.
- **Signed updates.** Update from a button, and go back to the previous version if you need to.
- **Little runs as root.** The panel itself is an ordinary user; one small process does what needs
  root and checks each request against its own rules.
- **People and rights.** Administrators, resellers and users, API tokens with limits, and a record
  of who changed what.
- **Sign in your way.** Password with a second factor, passkeys, Google, GitHub, Microsoft and
  others, or your own OpenID Connect provider.
- **English and Russian.** Light and dark.

## Quick start

You need a clean Debian 13 server on `x86_64` and root.

**1. Install.** One command:

```sh
curl -fsSL https://dl.globalart.hu/keel/install.sh \
  | bash -s -- --channel beta --product panel,dns --yes
```

The installer checks the signature of the release, brings everything the products need and starts
the panel on port 1500. The panel keeps its own data in PostgreSQL, which the installer adds when
there is none; it answers only the server itself, on port 5432. PostgreSQL for the databases of your
sites is a separate server you can install in the panel.

**2. Open the setup link** the installer prints at the end, and choose the login and the password of
the first administrator. The link works once. The browser warns about the self-signed certificate:
compare its fingerprint with the one the installer printed.

**3. Turn on the rest** in the panel, under Settings, Installation, Products. KeelKube is ready at
once: connect a cluster. KeelContainers needs one more command on the server:

```sh
keel containers setup
```

### Install it your way

| You want                                                        | Change in the command                                                                        |
| --------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| The stable version: earlier, with KeelPanel and KeelDNS alone   | leave out `--channel beta`                                                                   |
| Name servers alone, also on Debian 12 or Ubuntu 24.04 and newer | `--product dns`                                                                              |
| A panel closed to the network                                   | add `--listen 127.0.0.1:1500` and come in through `ssh -L 1500:127.0.0.1:1500 root@<server>` |

### After the installation

Run these on the server as root:

| Task                                                            | Command                                                                              |
| --------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| Check that everything works                                     | `runuser -u keel -- keel doctor`                                                     |
| Print the setup link again                                      | `journalctl -u keel -o cat \| grep '/setup?key=' \| tail -1`                         |
| Update, or use the button under Settings, Installation, Updates | `runuser -u keel -- keel update apply --wait`                                        |
| Go back to the previous version                                 | `runuser -u keel -- keel update rollback`                                            |
| Back up the panel                                               | `runuser -u keel -- keel backup`                                                     |
| Remove Keel with its settings, users and database               | `bash "$(dirname "$(readlink -f /usr/local/bin/keel)")/deploy/uninstall.sh" --purge` |

The [operator's guide](docs/operator/README.md) goes on from here: the first zone and site, a second
name server, moving from another panel, backups and what to do when something is wrong.

## Products

### KeelPanel: web hosting

Sites on nginx and PHP with Let's Encrypt certificates, MariaDB and PostgreSQL databases, mail, FTP,
a file manager and backups of each site. A site can also pass its domain to an application running
on the server.

<p align="center"><img src="docs/images/hosting.webp" alt="The list of sites in KeelPanel"></p>

### KeelDNS: name servers

Zones and records on bind, with templates, DNSSEC and a history of each zone. Pair a second server
once and it keeps a copy of every zone. For Kubernetes there is a
[cert-manager webhook](integrations/cert-manager).

<p align="center"><img src="docs/images/dns.webp" alt="The records of a zone in KeelDNS"></p>

### KeelContainers: Docker and Podman

Containers, images, volumes, networks and stacks from a compose file. Keel shows what will change
before it applies a file, and brings the previous version back when a changed container does not
start.

<p align="center"><img src="docs/images/containers.webp" alt="A compose stack in KeelContainers with the list of what will change"></p>

### KeelKube: Kubernetes

Connect clusters you already have. See their load and problems, read logs and events, edit YAML, open
a terminal in a pod, follow Helm and Flux. Keel gets only the rights you choose for it.

<p align="center"><img src="docs/images/kubernetes.webp" alt="The overview of a Kubernetes cluster in KeelKube"></p>

## Everything is a function

A screen, a command and an API call are the same function with the same rights, so whatever the panel
does can be scripted:

```sh
runuser -u keel -- keel ctl dns.zone.create --as anna name=example.com
runuser -u keel -- keel ctl dns.zone.list --as anna --out table
```

Products are built from modules on one core. How it works is in the
[design](docs/design/01-overview.md): [functions](docs/design/02-functions.md),
[access](docs/design/03-access.md), [modules](docs/design/05-modules.md) and
[the root boundary](docs/design/06-host.md).

## Contributing

The backend is Rust, the frontend is Angular, the database is PostgreSQL.
[Development](docs/development/README.md) tells what lies where and which checks CI runs, and
[milestones](docs/milestones.md) where the work stands. Work goes in pull requests to `dev`.

## License

[MIT](LICENSE)
