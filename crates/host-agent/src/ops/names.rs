use crate::policy::Policy;

pub(super) const BARE_NAME_LIMIT: usize = 32;

const SYSTEM: [&str; 84] = [
    "adm",
    "admin",
    "audio",
    "avahi",
    "backup",
    "bin",
    "bind",
    "cdrom",
    "chrony",
    "clamav",
    "colord",
    "crontab",
    "daemon",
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
    "plugdev",
    "polkitd",
    "postdrop",
    "postfix",
    "postgres",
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
    "users",
    "utmp",
    "uucp",
    "uuidd",
    "video",
    "vmail",
    "voice",
    "wheel",
    "www-data",
];

const PREFIXES: [&str; 5] = ["keel", "systemd-", "debian-", "kp_", "_"];

pub(super) fn bare(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= BARE_NAME_LIMIT
        && chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub(super) fn reserved(policy: &Policy, product: &str, name: &str) -> Option<String> {
    if SYSTEM.contains(&name) {
        return Some(format!("{name} is an account of the system"));
    }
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
    PREFIXES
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

    #[test]
    fn system_names_the_plugin_prefix_and_the_prefix_of_another_product_are_reserved() {
        let policy = Policy::parse(
            "policy:\n  uid_range: { from: 100000, to: 100009 }\n  plugins: { root: /p, user_prefix: kp_ }\n  products:\n    panel: { user_prefix: hp_, names: bare }\n    mail: { user_prefix: mx_ }\n",
        )
        .unwrap();
        for name in [
            "root",
            "www-data",
            "keel",
            "keel-panel-x",
            "keelx",
            "systemd-network",
            "debian-tor",
            "kp_acme",
            "mx_box",
            "postgres",
        ] {
            assert!(reserved(&policy, "panel", name).is_some(), "{name}");
        }
        for name in ["alice", "hp_old", "html", "kpx", "mx"] {
            assert_eq!(reserved(&policy, "panel", name), None, "{name}");
        }
    }
}
