use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::postgres;

const PHP: &str = "php";
const FPM: &str = "-fpm";
const PHP_COMMON: &str = "php-common";
const APACHE_PHP: &str = "libapache2-mod-php";
const EMBED_HEAD: &str = "libphp";
const EMBED_TAIL: &str = "-embed";
pub(crate) const CONTAINERS: &str = "containers";
pub(crate) const GUARD: &str = "guard";
pub(crate) const SSH: &str = "ssh";
pub(crate) const PODMAN: &str = "podman";
const NFTABLES: &str = "nftables";
const OPENSSH: &str = "openssh-server";
const NGINX: &str = "nginx";
const NGINX_FAMILY: [&str; 2] = ["nginx-", "libnginx-"];
const BIND_FAMILY: [&str; 1] = ["bind9-"];
const MAIL_FAMILY: [&str; 3] = ["postfix-", "dovecot-", "rspamd-"];
const ENGINES: [&str; 3] = [PODMAN, "docker.io", "docker-ce"];
pub(crate) const MARIADB_SERVER: &str = "mariadb-server";
const MARIADB_FAMILY: [&str; 2] = ["mariadb-", "libmariadb"];
const MARIADB_PROVIDERS: &str = "mariadb-plugin-provider-";
const MARIADB_VERSIONED: &str = "mariadb-server-";
const MYSQL_SERVERS: [&str; 5] = [
    "mysql-server",
    "mysql-community-server",
    "mysql-cluster-community-server",
    "percona-server-server",
    "percona-xtradb-cluster-server",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Packages,
    Php,
    Cluster,
    Mariadb,
    Setup(Recipe),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Recipe {
    Containers,
    Dns,
    Ftp,
    Guard,
    Mail,
    Ssh,
    Web,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Program {
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
    pub(crate) release: &'static str,
    pub(crate) packages: &'static [&'static str],
    pub(crate) versioned_by: &'static str,
    pub(crate) services: &'static [&'static str],
    pub(crate) kind: Kind,
    pub(crate) installable: bool,
    pub(crate) removable: bool,
    pub(crate) modules: &'static [Module],
    pub(crate) parts: &'static [&'static str],
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Module {
    pub(crate) id: &'static str,
    pub(crate) shared: bool,
    pub(crate) removable: bool,
}

const fn module(id: &'static str) -> Module {
    Module {
        id,
        shared: true,
        removable: true,
    }
}

static PHP_MODULES: [Module; 13] = [
    module("bcmath"),
    module("curl"),
    module("gd"),
    module("imagick"),
    module("intl"),
    module("mbstring"),
    module("mysql"),
    Module {
        id: "opcache",
        shared: false,
        removable: false,
    },
    module("pgsql"),
    module("redis"),
    module("soap"),
    module("xml"),
    module("zip"),
];

static PROGRAMS: [Program; 13] = [
    Program {
        id: "nginx",
        title: "nginx",
        release: "1.26",
        packages: &["nginx"],
        versioned_by: "nginx",
        services: &["nginx"],
        kind: Kind::Packages,
        installable: false,
        removable: false,
        modules: &[],
        parts: &[],
    },
    Program {
        id: PHP,
        title: "PHP",
        release: "8.4",
        packages: &["php-fpm"],
        versioned_by: "php-fpm",
        services: &[],
        kind: Kind::Php,
        installable: false,
        removable: false,
        modules: &PHP_MODULES,
        parts: &[],
    },
    Program {
        id: "vsftpd",
        title: "vsftpd",
        release: "3.0",
        packages: &["vsftpd", "libpam-pwdfile"],
        versioned_by: "vsftpd",
        services: &["vsftpd"],
        kind: Kind::Setup(Recipe::Ftp),
        installable: true,
        removable: false,
        modules: &[],
        parts: &[],
    },
    Program {
        id: "mariadb",
        title: "MariaDB",
        release: "11.8",
        packages: &["mariadb-server", "mariadb-client"],
        versioned_by: "mariadb-server",
        services: &["mariadb"],
        kind: Kind::Mariadb,
        installable: true,
        removable: true,
        modules: &[],
        parts: &[],
    },
    Program {
        id: postgres::PROGRAM,
        title: "PostgreSQL",
        release: postgres::VERSION,
        packages: &["postgresql"],
        versioned_by: "postgresql-17",
        services: &[postgres::SERVICE],
        kind: Kind::Cluster,
        installable: true,
        removable: true,
        modules: &[],
        parts: &[],
    },
    Program {
        id: "bind",
        title: "BIND",
        release: "9.20",
        packages: &["bind9", "bind9-utils", "bind9-dnsutils"],
        versioned_by: "bind9",
        services: &["named"],
        kind: Kind::Setup(Recipe::Dns),
        installable: true,
        removable: false,
        modules: &[],
        parts: &[],
    },
    Program {
        id: "postfix",
        title: "Postfix",
        release: "3.10",
        packages: &["postfix"],
        versioned_by: "postfix",
        services: &["postfix"],
        kind: Kind::Packages,
        installable: false,
        removable: false,
        modules: &[],
        parts: &[],
    },
    Program {
        id: "dovecot",
        title: "Dovecot",
        release: "2.4",
        packages: &[
            "dovecot-core",
            "dovecot-imapd",
            "dovecot-lmtpd",
            "dovecot-flatcurve",
        ],
        versioned_by: "dovecot-core",
        services: &["dovecot"],
        kind: Kind::Packages,
        installable: false,
        removable: false,
        modules: &[],
        parts: &[],
    },
    Program {
        id: "mail",
        title: "Mail",
        release: "3.10",
        packages: &[
            "postfix",
            "dovecot-core",
            "dovecot-imapd",
            "dovecot-lmtpd",
            "dovecot-flatcurve",
            "rspamd",
        ],
        versioned_by: "postfix",
        services: &["postfix", "dovecot"],
        kind: Kind::Setup(Recipe::Mail),
        installable: true,
        removable: false,
        modules: &[],
        parts: &["postfix", "dovecot"],
    },
    Program {
        id: "web",
        title: "Web server",
        release: "1.26",
        packages: &[
            NGINX,
            "php-fpm",
            "php-curl",
            "php-gd",
            "php-intl",
            "php-mbstring",
            "php-mysql",
            "php-xml",
            "php-zip",
        ],
        versioned_by: NGINX,
        services: &[NGINX],
        kind: Kind::Setup(Recipe::Web),
        installable: true,
        removable: false,
        modules: &[],
        parts: &[NGINX, PHP],
    },
    Program {
        id: CONTAINERS,
        title: "Containers",
        release: "5.4",
        packages: &[
            PODMAN,
            "catatonit",
            "crun",
            "netavark",
            "aardvark-dns",
            "uidmap",
            NFTABLES,
        ],
        versioned_by: PODMAN,
        services: &["keel-containers"],
        kind: Kind::Setup(Recipe::Containers),
        installable: true,
        removable: false,
        modules: &[],
        parts: &[],
    },
    Program {
        id: GUARD,
        title: "Firewall",
        release: "1.1",
        packages: &[NFTABLES],
        versioned_by: NFTABLES,
        services: &["keel-guard"],
        kind: Kind::Setup(Recipe::Guard),
        installable: true,
        removable: false,
        modules: &[],
        parts: &[],
    },
    Program {
        id: SSH,
        title: "SSH access",
        release: "10.0",
        packages: &[OPENSSH],
        versioned_by: OPENSSH,
        services: &["ssh"],
        kind: Kind::Setup(Recipe::Ssh),
        installable: true,
        removable: false,
        modules: &[],
        parts: &[],
    },
];

pub(crate) fn programs() -> impl Iterator<Item = &'static Program> {
    let carried = |program: &&Program| program.id != SSH || cfg!(feature = "access");
    PROGRAMS.iter().filter(carried)
}

pub(crate) fn program(id: &str) -> Option<&'static Program> {
    programs().find(|program| program.id == id)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Presence {
    Installed,
    Partial,
    Foreign,
    #[default]
    Absent,
}

impl Program {
    pub(crate) fn module(&self, id: &str) -> Option<&'static Module> {
        self.modules.iter().find(|module| module.id == id)
    }

    pub(crate) fn presence(&self, inventory: &Inventory) -> Presence {
        match self.kind {
            Kind::Cluster => match inventory.cluster {
                Presence::Installed if inventory.state(self.versioned_by) != Some(Held::Whole) => {
                    Presence::Partial
                }
                presence => presence,
            },
            Kind::Mariadb => {
                let whole = |package: &&str| inventory.state(package) == Some(Held::Whole);
                if inventory.state(self.versioned_by).is_none() {
                    Presence::Absent
                } else if !inventory.mariadb_unfinished && self.packages.iter().all(whole) {
                    Presence::Installed
                } else {
                    Presence::Partial
                }
            }
            Kind::Setup(Recipe::Containers) => {
                let engines: Vec<Held> = ENGINES
                    .iter()
                    .filter_map(|engine| inventory.state(engine))
                    .collect();
                match (engines.contains(&Held::Whole), inventory.containers) {
                    (true, true) => Presence::Installed,
                    (false, false) if engines.is_empty() => Presence::Absent,
                    _ => Presence::Partial,
                }
            }
            Kind::Setup(Recipe::Guard) => {
                match (self.presence_of_packages(inventory), inventory.guard) {
                    (Presence::Absent, false) => Presence::Absent,
                    (Presence::Installed, true) => Presence::Installed,
                    _ => Presence::Partial,
                }
            }
            Kind::Setup(Recipe::Ssh) => {
                match (self.presence_of_packages(inventory), inventory.access) {
                    (Presence::Partial, _) => Presence::Partial,
                    (Presence::Absent, Presence::Installed) => Presence::Partial,
                    (_, access) => access,
                }
            }
            Kind::Setup(Recipe::Web) => {
                let parts = self.parts.iter().filter_map(|part| program(part));
                let parts: Vec<Presence> = parts.map(|part| part.presence(inventory)).collect();
                let is = |presence: Presence| parts.iter().all(|part| *part == presence);
                let broken = |package: &&str| inventory.state(package) == Some(Held::Broken);
                if is(Presence::Installed) && !self.packages.iter().any(broken) {
                    Presence::Installed
                } else if is(Presence::Absent) {
                    Presence::Absent
                } else {
                    Presence::Partial
                }
            }
            Kind::Setup(Recipe::Dns) => match self.presence_of_packages(inventory) {
                Presence::Installed if inventory.dns_unprepared => Presence::Partial,
                presence => presence,
            },
            Kind::Setup(Recipe::Mail) => match self.presence_of_packages(inventory) {
                Presence::Installed if inventory.mail_unfinished => Presence::Partial,
                presence => presence,
            },
            Kind::Packages | Kind::Setup(Recipe::Ftp) => self.presence_of_packages(inventory),
            Kind::Php => {
                let states: Vec<Option<Held>> = inventory
                    .php_versions()
                    .iter()
                    .map(|version| inventory.state(&fpm(version)))
                    .collect();
                if states.contains(&Some(Held::Whole)) {
                    Presence::Installed
                } else {
                    presence_of(&states)
                }
            }
        }
    }

    fn presence_of_packages(&self, inventory: &Inventory) -> Presence {
        let states = self.packages.iter().map(|package| inventory.state(package));
        presence_of(&states.collect::<Vec<_>>())
    }

    pub(crate) fn version<'i>(&self, inventory: &'i Inventory) -> Option<&'i str> {
        match self.kind {
            Kind::Php => inventory
                .php_version()
                .and_then(|version| inventory.version(&fpm(&version))),
            Kind::Setup(Recipe::Containers) => {
                ENGINES.iter().find_map(|engine| inventory.version(engine))
            }
            Kind::Packages | Kind::Cluster | Kind::Mariadb | Kind::Setup(_) => {
                inventory.version(self.versioned_by)
            }
        }
    }

    pub(crate) fn services(&self, inventory: &Inventory) -> Vec<String> {
        match self.kind {
            Kind::Php => inventory
                .php_versions()
                .iter()
                .map(|version| fpm(version))
                .collect(),
            Kind::Packages | Kind::Cluster | Kind::Mariadb | Kind::Setup(_) => self
                .services
                .iter()
                .map(|service| (*service).to_owned())
                .collect(),
        }
    }

    pub(crate) fn listed_packages(&self, inventory: &Inventory) -> Vec<String> {
        let mut names: Vec<String> = self
            .packages
            .iter()
            .copied()
            .chain([self.versioned_by])
            .map(str::to_owned)
            .collect();
        if self.kind == Kind::Php {
            names.extend(self.services(inventory));
        }
        let mut listed: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            if !listed.contains(&name) {
                listed.push(name);
            }
        }
        listed
    }

    pub(crate) fn covers(&self, package: &str) -> bool {
        if self.packages.contains(&package) || package == self.versioned_by {
            return true;
        }
        match self.kind {
            Kind::Php => {
                package == PHP_COMMON
                    || self
                        .modules
                        .iter()
                        .any(|module| module.shared && package == shared_name(module))
                    || versioned_php(package)
            }
            Kind::Mariadb => of_family(&MARIADB_FAMILY, package),
            Kind::Setup(Recipe::Dns) => of_family(&BIND_FAMILY, package),
            Kind::Setup(Recipe::Mail) => of_family(&MAIL_FAMILY, package),
            Kind::Setup(Recipe::Web) => {
                of_family(&NGINX_FAMILY, package)
                    || program(PHP).is_some_and(|php| php.covers(package))
            }
            Kind::Packages
            | Kind::Cluster
            | Kind::Setup(Recipe::Containers | Recipe::Ftp | Recipe::Guard | Recipe::Ssh) => false,
        }
    }

    pub(crate) fn leaves_with(&self, package: &str) -> bool {
        self.kind == Kind::Mariadb && package.starts_with(MARIADB_PROVIDERS)
    }
}

impl Module {
    pub(crate) fn asked(&self, version: &str) -> String {
        if self.shared {
            shared_name(self)
        } else {
            self.held_by(version)
        }
    }

    pub(crate) fn held_by(&self, version: &str) -> String {
        format!("{PHP}{version}-{}", self.id)
    }

    pub(crate) fn packages(&self, version: &str) -> Vec<String> {
        let mut packages = vec![self.held_by(version)];
        if self.shared {
            packages.push(shared_name(self));
        }
        packages
    }
}

fn of_family(heads: &[&str], package: &str) -> bool {
    heads.iter().any(|head| package.starts_with(head))
}

fn shared_name(module: &Module) -> String {
    format!("{PHP}-{}", module.id)
}

pub(crate) fn fpm(version: &str) -> String {
    format!("{PHP}{version}{FPM}")
}

pub(crate) fn fpm_version(service: &str) -> Option<&str> {
    service
        .strip_prefix(PHP)?
        .strip_suffix(FPM)
        .filter(|version| is_version(version))
}

fn presence_of(states: &[Option<Held>]) -> Presence {
    if states.iter().all(Option::is_none) {
        Presence::Absent
    } else if states.iter().all(|state| *state == Some(Held::Whole)) {
        Presence::Installed
    } else {
        Presence::Partial
    }
}

fn other_mysql(package: &str) -> bool {
    MYSQL_SERVERS.iter().any(|head| package.starts_with(head))
        || package
            .strip_prefix(MARIADB_VERSIONED)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

fn versioned_php(package: &str) -> bool {
    if let Some(version) = package.strip_prefix(APACHE_PHP) {
        return is_version(version);
    }
    if let Some(version) = package
        .strip_prefix(EMBED_HEAD)
        .and_then(|rest| rest.strip_suffix(EMBED_TAIL))
    {
        return is_version(version);
    }
    package.strip_prefix(PHP).is_some_and(|rest| {
        is_version(
            rest.split_once('-')
                .map_or(rest, |(version, _extension)| version),
        )
    })
}

fn is_version(text: &str) -> bool {
    text.split_once('.').is_some_and(|(major, minor)| {
        [major, minor]
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Held {
    Whole,
    Broken,
}

#[derive(Debug, Default)]
pub(crate) struct Inventory {
    packages: BTreeMap<String, (Held, String)>,
    leaving: BTreeSet<String>,
    torn: BTreeSet<String>,
    cluster: Presence,
    mariadb_unfinished: bool,
    containers: bool,
    dns_unprepared: bool,
    guard: bool,
    mail_unfinished: bool,
    access: Presence,
}

impl Inventory {
    pub(crate) fn parse(text: &str) -> Self {
        let mut packages = BTreeMap::new();
        let mut leaving = BTreeSet::new();
        let mut torn = BTreeSet::new();
        for line in text.lines() {
            let mut fields = line.split('\t');
            let (Some(name), Some(status), Some(version)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let state = (status.as_bytes().get(1), status.as_bytes().get(2));
            let held = match state {
                (Some(b'n' | b'c') | None, _) => continue,
                (Some(b'i'), None | Some(b' ')) => Held::Whole,
                _ => Held::Broken,
            };
            if held == Held::Broken {
                if matches!(status.as_bytes().first(), Some(b'r' | b'p')) {
                    leaving.insert(name.to_owned());
                }
                if matches!(state, (Some(b'H'), _) | (_, Some(b'R'))) {
                    torn.insert(name.to_owned());
                }
            }
            packages
                .entry(name.to_owned())
                .and_modify(|(known, _)| {
                    if held == Held::Broken {
                        *known = Held::Broken;
                    }
                })
                .or_insert_with(|| (held, version.to_owned()));
        }
        Self {
            packages,
            leaving,
            torn,
            cluster: Presence::Absent,
            mariadb_unfinished: false,
            containers: false,
            dns_unprepared: false,
            guard: false,
            mail_unfinished: false,
            access: Presence::Absent,
        }
    }

    pub(crate) fn with_cluster(mut self, cluster: Presence) -> Self {
        self.cluster = cluster;
        self
    }

    pub(crate) fn with_mariadb_unfinished(mut self, unfinished: bool) -> Self {
        self.mariadb_unfinished = unfinished;
        self
    }

    pub(crate) fn with_containers(mut self, section: bool) -> Self {
        self.containers = section;
        self
    }

    pub(crate) fn with_guard(mut self, is_set_up: bool) -> Self {
        self.guard = is_set_up;
        self
    }

    pub(crate) fn with_dns_unprepared(mut self, unprepared: bool) -> Self {
        self.dns_unprepared = unprepared;
        self
    }

    pub(crate) fn with_mail_unfinished(mut self, unfinished: bool) -> Self {
        self.mail_unfinished = unfinished;
        self
    }

    pub(crate) fn with_access(mut self, access: Presence) -> Self {
        self.access = access;
        self
    }

    pub(crate) fn other_mysql(&self) -> Option<&str> {
        self.packages
            .keys()
            .map(String::as_str)
            .find(|package| other_mysql(package))
    }

    pub(crate) fn leaving(&self, package: &str) -> bool {
        self.leaving.contains(package)
    }

    pub(crate) fn torn(&self, package: &str) -> bool {
        self.torn.contains(package)
    }

    pub(crate) fn state(&self, package: &str) -> Option<Held> {
        self.packages.get(package).map(|(held, _)| *held)
    }

    pub(crate) fn version(&self, package: &str) -> Option<&str> {
        self.packages
            .get(package)
            .filter(|(held, _)| *held == Held::Whole)
            .map(|(_, version)| version.as_str())
    }

    pub(crate) fn broken(&self, program: &Program) -> Vec<&str> {
        self.packages
            .iter()
            .filter(|(name, (held, _))| *held == Held::Broken && program.covers(name))
            .map(|(name, _)| name.as_str())
            .collect()
    }

    pub(crate) fn php_versions(&self) -> Vec<String> {
        let mut versions: Vec<&str> = self
            .packages
            .keys()
            .filter_map(|name| fpm_version(name))
            .collect();
        versions.sort_by_key(|version| numbers(version));
        versions.into_iter().map(str::to_owned).collect()
    }

    pub(crate) fn php_version(&self) -> Option<String> {
        let versions = self.php_versions();
        let preferred = self
            .packages
            .get("php-fpm")
            .map(|(_, version)| default_php(version))
            .filter(|version| versions.iter().any(|known| known == version));
        preferred.map(str::to_owned).or(versions.last().cloned())
    }
}

fn default_php(version: &str) -> &str {
    let without_epoch = version.split_once(':').map_or(version, |(_, rest)| rest);
    without_epoch
        .split(['+', '-', '~'])
        .next()
        .unwrap_or(without_epoch)
}

fn numbers(version: &str) -> Vec<u32> {
    version
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEBIAN_13: &str = "libc6\tii \t2.41-12+deb13u6\nmariadb-server\tii \t1:11.8.3-0+deb13u1\nnginx\tii \t1.26.3-3+deb13u1\nphp-common\tii \t2:96\nphp-curl\tun \t\nphp-fpm\tii \t2:8.4+96\nphp8.4-curl\trc \t8.4.29-1~deb13u1\nphp8.4-fpm\tii \t8.4.29-1~deb13u1\nphp8.4-gd\tiHR\t8.4.29-1~deb13u1\nphp8.4-opcache\tii \t8.4.29-1~deb13u1\npostgresql\tii \t17+278\npostgresql-17\tii \t17.12-0+deb13u1\nvsftpd\tiF \t3.0.5-0.2\n";

    #[test]
    fn a_program_is_there_when_its_packages_are_whole_and_postgresql_never_by_packages_alone() {
        let inventory = Inventory::parse(DEBIAN_13);
        let expected = [
            ("nginx", Presence::Installed, Some("1.26.3-3+deb13u1")),
            ("php", Presence::Installed, Some("8.4.29-1~deb13u1")),
            ("vsftpd", Presence::Partial, None),
            ("mariadb", Presence::Partial, Some("1:11.8.3-0+deb13u1")),
            ("postgresql", Presence::Absent, Some("17.12-0+deb13u1")),
            ("bind", Presence::Absent, None),
            ("postfix", Presence::Absent, None),
            ("dovecot", Presence::Absent, None),
            ("mail", Presence::Absent, None),
            ("web", Presence::Installed, Some("1.26.3-3+deb13u1")),
            ("containers", Presence::Absent, None),
            ("guard", Presence::Absent, None),
        ];
        let ids = programs().map(|program| program.id);
        let ids: Vec<_> = ids.filter(|id| *id != SSH).collect();
        assert_eq!(ids, expected.map(|(id, ..)| id));
        assert_eq!(program(SSH).is_some(), cfg!(feature = "access"));
        for (id, presence, version) in expected {
            let program = program(id).unwrap();
            assert_eq!(program.presence(&inventory), presence, "{id}");
            assert_eq!(program.version(&inventory), version, "{id}");
        }
        assert_eq!(program("apache2"), None);
    }

    #[test]
    fn postgresql_is_there_with_the_server_for_clients_and_the_package_that_runs_it() {
        let postgresql = program("postgresql").unwrap();
        for (cluster, packages, presence) in [
            (Presence::Installed, DEBIAN_13, Presence::Installed),
            (Presence::Installed, "", Presence::Partial),
            (Presence::Partial, DEBIAN_13, Presence::Partial),
            (Presence::Foreign, DEBIAN_13, Presence::Foreign),
            (Presence::Foreign, "", Presence::Foreign),
            (Presence::Absent, DEBIAN_13, Presence::Absent),
        ] {
            let inventory = Inventory::parse(packages).with_cluster(cluster);
            assert_eq!(postgresql.presence(&inventory), presence);
        }
    }

    #[test]
    fn mariadb_is_there_with_a_whole_server_and_no_unfinished_work_and_never_by_its_client() {
        let mariadb = program("mariadb").unwrap();
        let client = "mariadb-client\tii \t1:11.8.3\n";
        let server = "mariadb-server\tii \t1:11.8.3\n";
        let both = [client, server].concat();
        let broken = [client, "mariadb-server\tiF \t1:11.8.3\n"].concat();
        for (packages, unfinished, presence) in [
            ("", false, Presence::Absent),
            (client, true, Presence::Absent),
            (server, false, Presence::Partial),
            (both.as_str(), false, Presence::Installed),
            (both.as_str(), true, Presence::Partial),
            (broken.as_str(), false, Presence::Partial),
        ] {
            let inventory = Inventory::parse(packages).with_mariadb_unfinished(unfinished);
            assert_eq!(mariadb.presence(&inventory), presence, "{packages}");
        }
    }

    #[test]
    fn containers_are_there_with_an_engine_and_the_section_of_the_policy() {
        let containers = program(CONTAINERS).unwrap();
        let podman = "podman\tii \t5.4.2+ds1-2+b1\n";
        let docker = "docker-ce\tii \t5:29.0.1-1\n";
        for (packages, section, presence, version) in [
            ("", false, Presence::Absent, None),
            ("", true, Presence::Partial, None),
            (podman, false, Presence::Partial, Some("5.4.2+ds1-2+b1")),
            (podman, true, Presence::Installed, Some("5.4.2+ds1-2+b1")),
            (docker, true, Presence::Installed, Some("5:29.0.1-1")),
            ("podman\tiF \t5.4.2\n", true, Presence::Partial, None),
        ] {
            let inventory = Inventory::parse(packages).with_containers(section);
            assert_eq!(containers.presence(&inventory), presence, "{packages}");
            assert_eq!(containers.version(&inventory), version, "{packages}");
        }
        assert!(containers.covers("netavark"));
        assert!(!containers.covers("docker-ce"));
    }

    #[test]
    fn the_firewall_is_there_with_its_package_and_its_setup() {
        let guard = program(GUARD).unwrap();
        let nftables = "nftables\tii \t1.1.3-1\n";
        for (packages, is_set_up, presence) in [
            ("", false, Presence::Absent),
            ("", true, Presence::Partial),
            (nftables, false, Presence::Partial),
            (nftables, true, Presence::Installed),
            ("nftables\tiF \t1.1.3-1\n", true, Presence::Partial),
        ] {
            let inventory = Inventory::parse(packages).with_guard(is_set_up);
            assert_eq!(
                guard.presence(&inventory),
                presence,
                "{packages}{is_set_up}"
            );
        }
        assert!(!guard.removable);
    }

    #[test]
    fn access_is_there_by_the_rules_of_keel_and_never_by_the_server_of_ssh_alone() {
        let ssh = PROGRAMS.iter().find(|program| program.id == SSH).unwrap();
        let server = "openssh-server\tii \t1:10.0p1-7\n";
        for (packages, access, presence) in [
            ("", Presence::Absent, Presence::Absent),
            (server, Presence::Absent, Presence::Absent),
            (server, Presence::Partial, Presence::Partial),
            (server, Presence::Installed, Presence::Installed),
            ("", Presence::Installed, Presence::Partial),
            (
                "openssh-server\tiF \t1\n",
                Presence::Installed,
                Presence::Partial,
            ),
        ] {
            let inventory = Inventory::parse(packages).with_access(access);
            assert_eq!(ssh.presence(&inventory), presence, "{packages}{access:?}");
        }
        assert!(!ssh.removable);
    }

    #[test]
    fn mail_is_there_with_both_servers_and_its_signer_and_covers_what_comes_from_their_sources() {
        let mail = program("mail").unwrap();
        let servers = [
            "postfix",
            "dovecot-core",
            "dovecot-imapd",
            "dovecot-lmtpd",
            "dovecot-flatcurve",
            "",
        ]
        .join("\tii \t3.10.4\n");
        let whole = servers.clone() + "rspamd\tii \t3.12.1\n";
        for (packages, unfinished, presence) in [
            ("", true, Presence::Absent),
            ("postfix\tii \t3.10.4\n", true, Presence::Partial),
            (servers.as_str(), true, Presence::Partial),
            (whole.as_str(), true, Presence::Partial),
            (whole.as_str(), false, Presence::Installed),
        ] {
            let inventory = Inventory::parse(packages).with_mail_unfinished(unfinished);
            assert_eq!(mail.presence(&inventory), presence, "{packages}");
        }
        assert_eq!(mail.version(&Inventory::parse(&whole)), Some("3.10.4"));
        for own in ["postfix-sqlite", "dovecot-sieve", "rspamd"] {
            assert!(mail.covers(own), "{own}");
        }
        let bind = program("bind").unwrap();
        assert!(bind.covers("bind9-libs") && !bind.covers("bind9utils"));
        assert!(!mail.covers("bind9-libs") && !program("vsftpd").unwrap().covers("libpam0g"));
        let parts = mail
            .parts
            .iter()
            .flat_map(|part| program(part).unwrap().packages);
        assert!(parts.chain(&["rspamd"]).eq(mail.packages));
    }

    #[test]
    fn the_web_server_is_there_with_nginx_and_any_php_and_a_removed_module_is_not_missed() {
        let web = program("web").unwrap();
        let nginx = "nginx\tii \t1.26.3\n";
        let php = "php8.3-fpm\tii \t8.3.6\n";
        let whole = [nginx, php].concat();
        let broken = [nginx, php, "php-gd\tiF \t2:8.4\n"].concat();
        for (packages, presence) in [
            ("", Presence::Absent),
            (nginx, Presence::Partial),
            (php, Presence::Partial),
            (whole.as_str(), Presence::Installed),
            (broken.as_str(), Presence::Partial),
        ] {
            let found = web.presence(&Inventory::parse(packages));
            assert_eq!(found, presence, "{packages}");
        }
        for own in ["nginx-common", "libnginx-mod-stream", "php8.4-cli"] {
            assert!(web.covers(own), "{own}");
        }
        assert!(!web.covers("mariadb-server") && !web.covers("bind9-libs"));
    }

    #[test]
    fn an_unfinished_package_is_told_by_what_dpkg_was_doing_to_it() {
        for (status, leaving, torn) in [
            ("rF ", true, false),
            ("rH ", true, true),
            ("pU ", true, false),
            ("iH ", false, true),
            ("iHR", false, true),
            ("iiR", false, true),
            ("iFR", false, true),
            ("iF ", false, false),
            ("iU ", false, false),
            ("iW ", false, false),
            ("ii ", false, false),
            ("ri ", false, false),
            ("rc ", false, false),
        ] {
            let inventory = Inventory::parse(&format!("mariadb-server\t{status}\t1:11.8.3\n"));
            assert_eq!(inventory.leaving(MARIADB_SERVER), leaving, "{status}");
            assert_eq!(inventory.torn(MARIADB_SERVER), torn, "{status}");
        }
    }

    #[test]
    fn another_mysql_server_is_told_from_the_packages_of_mariadb() {
        let found = |package: &str| {
            Inventory::parse(&format!("{package}\tii \t1\n"))
                .other_mysql()
                .is_some()
        };
        for other in [
            "mysql-server-8.0",
            "mariadb-server-10.6",
            "mysql-community-server",
        ] {
            assert!(found(other), "{other}");
        }
        for own in [
            "mariadb-server",
            "mariadb-server-core",
            "default-mysql-server",
            "mysql-common",
            "php8.4-mysql",
        ] {
            assert!(!found(own), "{own}");
        }
    }

    #[test]
    fn a_package_is_whole_broken_or_not_held_by_its_dpkg_state() {
        let inventory = Inventory::parse(DEBIAN_13);
        assert_eq!(inventory.state("nginx"), Some(Held::Whole));
        assert_eq!(inventory.state("vsftpd"), Some(Held::Broken));
        assert_eq!(inventory.state("php8.4-gd"), Some(Held::Broken));
        assert_eq!(inventory.version("php8.4-gd"), None);
        for absent in ["php-curl", "php8.4-curl", "nosuch"] {
            assert_eq!(inventory.state(absent), None, "{absent}");
        }
        let twice = Inventory::parse("libx\tii \t1\nlibx\tiU \t1\n");
        assert_eq!(twice.state("libx"), Some(Held::Broken));
    }

    #[test]
    fn the_php_of_the_modules_is_the_one_of_the_default_package_and_else_the_newest() {
        let two = "php8.4-fpm\tii \t8.4.29\nphp8.10-fpm\tii \t8.10.1\nphp8.x-fpm\tii \t1\n";
        let inventory = Inventory::parse(two);
        assert_eq!(inventory.php_versions(), ["8.4", "8.10"]);
        assert_eq!(inventory.php_version().as_deref(), Some("8.10"));
        let inventory = Inventory::parse(&format!("{two}php-fpm\tii \t2:8.4+96\n"));
        assert_eq!(inventory.php_version().as_deref(), Some("8.4"));
        assert_eq!(Inventory::default().php_version(), None);
    }

    #[test]
    fn a_module_asks_for_the_default_package_and_opcache_for_the_one_of_the_version() {
        let php = program("php").unwrap();
        let curl = php.module("curl").unwrap();
        assert_eq!(curl.asked("8.4"), "php-curl");
        assert_eq!(curl.packages("8.4"), ["php8.4-curl", "php-curl"]);
        let opcache = php.module("opcache").unwrap();
        assert_eq!(opcache.asked("8.4"), "php8.4-opcache");
        assert!(!opcache.removable);
        assert_eq!(php.module("xdebug"), None);
        assert_eq!(program("nginx").unwrap().module("curl"), None);
    }

    #[test]
    fn php_covers_the_packages_of_its_own_sources_and_nothing_that_only_looks_like_them() {
        let php = program("php").unwrap();
        for own in [
            "php-fpm",
            "php-common",
            "php-gd",
            "php8.4",
            "php8.4-common",
            "libapache2-mod-php8.4",
            "libphp8.4-embed",
        ] {
            assert!(php.covers(own), "{own}");
        }
        for foreign in [
            "php-symfony-console",
            "phpmyadmin",
            "php-opcache",
            "php8",
            "libphp-phpmailer",
            "libapache2-mod-php-extra",
            "libgd3",
        ] {
            assert!(!php.covers(foreign), "{foreign}");
        }
    }
}
