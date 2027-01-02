use std::collections::BTreeSet;
use std::fmt::Write as _;

use ipnet::IpNet;

use crate::blocks::{Ports, Service, Settings};

pub const ROOT: &str = "etc/fail2ban";
pub const JAILS: &str = "jail.d";
pub const FILE: &str = "keel-guard.conf";
pub const SHIPPED: &str = "defaults-debian.conf";

const ACTIONS: &str = "action.d";
const FILTERS: &str = "filter.d";
const MAIL_FILTER: &str = "keel-guard-mail.conf";
const FTP_FILTER: &str = "keel-guard-ftp.conf";
const SSH_RECORDS: u32 = 2;

const ACTION: &str = "[Definition]
actionflush = /opt/keel/bin/current guard unblock <service> --expired
actionban = /opt/keel/bin/current guard block <service> <ip> --failures <failures> --since <time>
actionunban = /opt/keel/bin/current guard unblock <service> <ip> --expired
";

const MAIL: &str = r"[INCLUDES]
before = common.conf

[Definition]
_daemon = dovecot
failregex = ^%(__prefix_line)sauth\([^,()\s]*,<ADDR>,sasl:[\w-]+\)(?:<\S*>)?: [\w-]+: (?:[Uu]nknown user|[Pp]assword mismatch)\s*$
journalmatch = _SYSTEMD_UNIT=dovecot.service
";

const FTP: &str = r#"[INCLUDES]
before = common.conf

[Definition]
_daemon = vsftpd
failregex = ^(?:%(__prefix_line)s|\s*)(?:\[pid \d+\] )?\[.*\] FAIL LOGIN: Client "<ADDR>"\s*$
journalmatch = _SYSTEMD_UNIT=vsftpd.service
"#;

const SSH: &str =
    r#"sshd[mode=normal, publickey=ignore, journalmatch="_SYSTEMD_UNIT=ssh.service _UID=0"]"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub folder: &'static str,
    pub name: &'static str,
}

impl Place {
    pub fn path(self) -> String {
        format!("{ROOT}/{}/{}", self.folder, self.name)
    }
}

const JAIL: Place = Place {
    folder: JAILS,
    name: FILE,
};
const REST: [(Place, &str); 3] = [
    (
        Place {
            folder: ACTIONS,
            name: FILE,
        },
        ACTION,
    ),
    (
        Place {
            folder: FILTERS,
            name: MAIL_FILTER,
        },
        MAIL,
    ),
    (
        Place {
            folder: FILTERS,
            name: FTP_FILTER,
        },
        FTP,
    ),
];

pub fn places() -> [Place; 4] {
    [JAIL, REST[0].0, REST[1].0, REST[2].0]
}

pub fn jail_of(service: Service) -> String {
    format!("keel-guard-{service}")
}

pub fn files(settings: Settings, ports: &Ports, allowed: &BTreeSet<IpNet>) -> Vec<(Place, String)> {
    let mut jails = "[sshd]\nenabled = false\n".to_owned();
    for service in ports.keys() {
        jails += &jail(*service, settings, allowed);
    }
    let rest = REST.map(|(place, text)| (place, text.to_owned()));
    rest.into_iter().chain([(JAIL, jails)]).collect()
}

fn jail(service: Service, settings: Settings, allowed: &BTreeSet<IpNet>) -> String {
    let (filter, records) = match service {
        Service::Ssh => (SSH, SSH_RECORDS),
        Service::Mail => ("keel-guard-mail", 1),
        Service::Ftp => ("keel-guard-ftp", 1),
    };
    let mut ignored = "127.0.0.0/8 ::1".to_owned();
    for network in allowed {
        let _ = write!(ignored, " {network}");
    }
    format!(
        "
[{}]
enabled = true
backend = systemd
filter = {filter}
usedns = no
ignoreself = true
ignoreip = {ignored}
maxretry = {}
findtime = {}
bantime = {}
bantime.increment = false
action = keel-guard[service={service}]
",
        jail_of(service),
        settings.attempts() * records,
        settings.window(),
        settings.term()
    )
}
