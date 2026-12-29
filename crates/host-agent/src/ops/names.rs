use crate::policy::Policy;

pub(super) const BARE_NAME_LIMIT: usize = 32;

const SYSTEM: [&str; 98] = [
    "abuse",
    "adm",
    "admin",
    "anonymous",
    "apache",
    "audio",
    "avahi",
    "backup",
    "bin",
    "bind",
    "caddy",
    "cdrom",
    "chrony",
    "clamav",
    "colord",
    "crontab",
    "daemon",
    "debian",
    "dialout",
    "dip",
    "disk",
    "dnsmasq",
    "docker",
    "dovecot",
    "dovenull",
    "fax",
    "floppy",
    "ftp",
    "games",
    "geoclue",
    "gnats",
    "haproxy",
    "hostmaster",
    "html",
    "input",
    "irc",
    "kmem",
    "kvm",
    "libvirt",
    "list",
    "lp",
    "lxd",
    "mail",
    "man",
    "memcache",
    "memcached",
    "messagebus",
    "mysql",
    "netdev",
    "news",
    "nginx",
    "nobody",
    "nogroup",
    "ntp",
    "ntpsec",
    "opendkim",
    "operator",
    "plocate",
    "plugdev",
    "polkitd",
    "postdrop",
    "postfix",
    "postgres",
    "postmaster",
    "proxy",
    "pulse",
    "redis",
    "render",
    "root",
    "rtkit",
    "saned",
    "sasl",
    "sgx",
    "shadow",
    "src",
    "ssh",
    "sshd",
    "ssl-cert",
    "staff",
    "sudo",
    "sync",
    "sys",
    "tape",
    "tcpdump",
    "tss",
    "tty",
    "ubuntu",
    "unbound",
    "users",
    "utmp",
    "uucp",
    "uuidd",
    "video",
    "vmail",
    "voice",
    "webmaster",
    "wheel",
    "www-data",
];

const SYSTEM_PREFIXES: [&str; 3] = ["systemd-", "debian-", "_"];

const CLAIMED_PREFIXES: [&str; 2] = ["keel", "kp_"];

pub(super) fn bare(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= BARE_NAME_LIMIT
        && chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub(super) fn claimed(policy: &Policy, product: &str, name: &str) -> Option<String> {
    if let Some(plugins) = policy.plugins()
        && name.starts_with(plugins.user_prefix.as_str())
    {
        return Some(format!(
            "{name} starts with {}, the prefix of the plugin accounts",
            plugins.user_prefix
        ));
    }
    if let Some((other, prefix)) = policy
        .user_prefixes()
        .find(|(other, prefix)| *other != product && name.starts_with(prefix))
    {
        return Some(format!(
            "{name} starts with {prefix}, the prefix of the accounts of the product {other}"
        ));
    }
    CLAIMED_PREFIXES
        .iter()
        .find(|prefix| name.starts_with(**prefix))
        .map(|prefix| format!("{name} starts with {prefix}, which Keel keeps for its own accounts"))
}

pub(super) fn reserved(policy: &Policy, product: &str, name: &str) -> Option<String> {
    if let Some(reason) = claimed(policy, product, name) {
        return Some(reason);
    }
    if SYSTEM.contains(&name) {
        return Some(format!("{name} is an account of the system"));
    }
    if policy.reserved().iter().any(|kept| kept == name) {
        return Some(format!("{name} is reserved by the policy"));
    }
    SYSTEM_PREFIXES
        .iter()
        .find(|prefix| name.starts_with(**prefix))
        .map(|prefix| format!("{name} starts with {prefix}, which the system keeps"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_name_starts_with_a_letter_and_carries_the_characters_the_tools_accept() {
        for name in ["alice", "a", "site-1", "hp_old", &"a".repeat(32)] {
            assert!(bare(name), "{name}");
        }
        for name in [
            "",
            "Alice",
            "1site",
            "-x",
            "../x",
            "a/b",
            "a b",
            "a.b",
            "a$",
            &"a".repeat(33),
        ] {
            assert!(!bare(name), "{name}");
        }
    }

    const PACKAGE_ACCOUNTS: [(&str, &[&str]); 26] = [
        ("curl", &[]),
        ("ca-certificates", &[]),
        ("openssl", &[]),
        ("zstd", &[]),
        ("postgresql", &["postgres", "ssl-cert"]),
        ("nginx", &["www-data", "nginx"]),
        (
            "php-fpm",
            &["www-data", "systemd-network", "systemd-journal"],
        ),
        ("php-curl", &[]),
        ("php-gd", &[]),
        ("php-intl", &[]),
        ("php-mbstring", &[]),
        ("php-mysql", &[]),
        ("php-xml", &[]),
        ("php-zip", &[]),
        ("mariadb-server", &["mysql"]),
        ("mariadb-client", &[]),
        ("postfix", &["postfix", "postdrop"]),
        ("dovecot-core", &["dovecot", "dovenull"]),
        ("dovecot-imapd", &[]),
        ("dovecot-lmtpd", &[]),
        ("vsftpd", &["ftp"]),
        ("libpam-pwdfile", &[]),
        ("bind9", &["bind"]),
        ("bind9-utils", &[]),
        ("bind9-dnsutils", &[]),
        ("rspamd", &["_rspamd"]),
    ];

    fn policy() -> Policy {
        Policy::parse(
            "policy:\n  uid_range: { from: 100000, to: 100009 }\n  reserved: [acme]\n  plugins: { root: /p, user_prefix: kp_ }\n  products:\n    panel: { user_prefix: hp_, names: bare }\n    mail: { user_prefix: mx_ }\n",
        )
        .unwrap()
    }

    #[test]
    fn keel_the_plugins_and_other_products_claim_their_names_for_every_account_operation() {
        let policy = policy();
        for name in ["keel", "keel-panel-x", "keelx", "kp_acme", "mx_box"] {
            assert!(claimed(&policy, "panel", name).is_some(), "{name}");
            assert!(reserved(&policy, "panel", name).is_some(), "{name}");
        }
        assert!(
            claimed(&policy, "panel", "kp_acme")
                .unwrap()
                .contains("plugin")
        );
        for name in [
            "root",
            "www-data",
            "html",
            "nginx",
            "acme",
            "systemd-network",
            "_apt",
        ] {
            assert_eq!(claimed(&policy, "panel", name), None, "{name}");
        }
    }

    #[test]
    fn system_names_names_the_policy_reserves_and_system_prefixes_stop_a_new_account() {
        let policy = policy();
        for name in [
            "root",
            "www-data",
            "html",
            "debian",
            "ubuntu",
            "postmaster",
            "webmaster",
            "abuse",
            "caddy",
            "apache",
            "memcached",
            "plocate",
            "systemd-network",
            "debian-tor",
            "_apt",
        ] {
            assert!(
                reserved(&policy, "panel", name).is_some_and(|reason| reason.contains("system")),
                "{name}"
            );
        }
        assert_eq!(
            reserved(&policy, "panel", "acme").as_deref(),
            Some("acme is reserved by the policy")
        );
        for name in ["alice", "hp_old", "kpx", "mx", "acme2"] {
            assert_eq!(reserved(&policy, "panel", name), None, "{name}");
        }
    }

    #[test]
    fn every_account_a_package_of_the_shipped_policy_installs_is_reserved() {
        let shipped = include_str!("../../../../deploy/agent.yaml");
        let policy = Policy::parse(shipped).unwrap();
        for package in policy.allowed_packages() {
            let (_, accounts) = PACKAGE_ACCOUNTS
                .iter()
                .find(|(name, _)| name == package)
                .unwrap_or_else(|| {
                    panic!(
                        "{package} is allowed by deploy/agent.yaml but has no row of accounts here"
                    )
                });
            for account in *accounts {
                assert!(
                    reserved(&policy, "panel", account).is_some(),
                    "{account} of {package}"
                );
            }
        }
    }
}
