use serde::Serialize;

use super::catalogue::{Kind, Module, Program};
use crate::ops::mariadb::server;
use crate::policy::Policy;

const SERVICES: &str = "services";
const EXEC_ALLOW: &str = "exec_allow";
const SOFTWARE_ALLOW: &str = "software.allow";
const PACKAGES_ALLOW: &str = "packages.allow";

const FIRST: [&str; 15] = [
    "curl",
    "ca-certificates",
    "openssl",
    "zstd",
    "postgresql",
    "nginx",
    "php-fpm",
    "mariadb-server",
    "mariadb-client",
    "postfix",
    "dovecot-core",
    "dovecot-imapd",
    "dovecot-lmtpd",
    "vsftpd",
    "libpam-pwdfile",
];
const BIND: [&str; 3] = ["bind9", "bind9-utils", "bind9-dnsutils"];
const PHP_MODULES: [&str; 7] = [
    "php-curl",
    "php-gd",
    "php-intl",
    "php-mbstring",
    "php-mysql",
    "php-xml",
    "php-zip",
];
const SHIPPED: [&[&[&str]]; 3] = [&[&FIRST], &[&FIRST, &BIND], &[&FIRST, &BIND, &PHP_MODULES]];

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Missing {
    key: &'static str,
    add: Vec<String>,
}

impl std::fmt::Display for Missing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} lacks {}", self.key, self.add.join(", "))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Grant<'p> {
    Named(&'p [String]),
    Whole,
    Packages(&'p [String]),
}

impl<'p> Grant<'p> {
    pub(crate) fn of(policy: &'p Policy) -> Self {
        let packages = policy.allowed_packages();
        match policy.allowed_software() {
            Some(allowed) => Self::Named(allowed),
            None if shipped(packages) => Self::Whole,
            None => Self::Packages(packages),
        }
    }

    pub(crate) fn program(&self, program: &Program) -> Option<Missing> {
        match self {
            Self::Whole => None,
            Self::Named(allowed) => named(allowed, program),
            Self::Packages(allowed) => lacking(
                allowed,
                program
                    .packages
                    .iter()
                    .map(|package| (*package).to_owned())
                    .collect(),
            ),
        }
    }

    pub(crate) fn module(
        &self,
        program: &Program,
        module: &Module,
        version: &str,
    ) -> Option<Missing> {
        match self {
            Self::Whole => None,
            Self::Named(allowed) => named(allowed, program),
            Self::Packages(allowed) => lacking(allowed, vec![module.asked(version)]),
        }
    }
}

pub(crate) fn unserved(policy: &Policy, program: &Program) -> Option<Missing> {
    if program.kind != Kind::Mariadb {
        return None;
    }
    let closed: Vec<String> = program
        .services
        .iter()
        .filter(|service| !policy.allows_service(service))
        .map(|service| (*service).to_owned())
        .collect();
    if !closed.is_empty() {
        return Some(Missing {
            key: SERVICES,
            add: closed,
        });
    }
    server::reachable(policy).is_err().then(|| Missing {
        key: EXEC_ALLOW,
        add: vec![server::CLIENT_ENTRY.to_owned()],
    })
}

fn named(allowed: &[String], program: &Program) -> Option<Missing> {
    (!allowed.iter().any(|id| id == program.id)).then(|| Missing {
        key: SOFTWARE_ALLOW,
        add: vec![program.id.to_owned()],
    })
}

fn lacking(allowed: &[String], mut packages: Vec<String>) -> Option<Missing> {
    packages.retain(|package| !allowed.contains(package));
    (!packages.is_empty()).then_some(Missing {
        key: PACKAGES_ALLOW,
        add: packages,
    })
}

fn shipped(packages: &[String]) -> bool {
    SHIPPED.iter().any(|parts| {
        let listed = |name: &str| parts.iter().any(|part| part.contains(&name));
        packages.iter().all(|package| listed(package))
            && parts
                .iter()
                .flat_map(|part| part.iter())
                .all(|name| packages.iter().any(|package| package == name))
    })
}

#[cfg(test)]
mod tests {
    use super::super::catalogue::{PROGRAMS, program};
    use super::*;
    use crate::policy::PolicyError;

    fn policy(tail: &str) -> Policy {
        Policy::parse(&format!("policy:\n{tail}")).unwrap()
    }

    fn list(parts: &[&[&str]]) -> String {
        format!("  packages: {{ allow: [{}] }}\n", parts.concat().join(", "))
    }

    #[test]
    fn without_the_key_the_whole_catalogue_is_allowed_only_under_a_list_that_was_shipped() {
        for parts in SHIPPED {
            let mut reordered = parts.concat();
            reordered.reverse();
            let policy = policy(&list(&[&reordered]));
            assert_eq!(Grant::of(&policy), Grant::Whole);
        }
        let short = policy(&list(&[&FIRST[1..]]));
        let longer = policy(&list(&[&FIRST, &["htop"]]));
        let part = policy(&list(&[&FIRST, &BIND[1..]]));
        for policy in [
            &short,
            &longer,
            &part,
            &policy("  packages: { allow: [] }\n"),
        ] {
            assert!(matches!(Grant::of(policy), Grant::Packages(_)));
        }
        let twice = policy(&list(&[&FIRST, &["curl"]]));
        assert_eq!(Grant::of(&twice), Grant::Whole);
        assert!(matches!(
            Grant::of(&policy("  uid_range: { from: 1000, to: 2000 }\n")),
            Grant::Packages([])
        ));
    }

    #[test]
    fn a_shortened_list_allows_what_it_names_and_says_which_package_is_missing() {
        let policy = policy("  packages: { allow: [nginx, php-gd, dovecot-core] }\n");
        let grant = Grant::of(&policy);
        let php = program("php").unwrap();
        let missing = |module: &str| {
            grant
                .module(php, php.module(module).unwrap(), "8.4")
                .map(|missing| missing.to_string())
        };
        assert_eq!(missing("gd"), None);
        assert_eq!(
            missing("curl").as_deref(),
            Some("packages.allow lacks php-curl")
        );
        assert_eq!(
            missing("opcache").as_deref(),
            Some("packages.allow lacks php8.4-opcache")
        );
        assert_eq!(grant.program(program("nginx").unwrap()), None);
        assert_eq!(
            grant.program(program("dovecot").unwrap()).unwrap().add,
            ["dovecot-imapd", "dovecot-lmtpd"]
        );
    }

    #[test]
    fn the_key_decides_alone_and_names_only_programs_of_the_catalogue() {
        let policy = policy(&format!(
            "{}  software: {{ allow: [nginx] }}\n",
            list(SHIPPED[0])
        ));
        let grant = Grant::of(&policy);
        let php = program("php").unwrap();
        assert_eq!(grant.program(program("nginx").unwrap()), None);
        assert_eq!(
            grant
                .module(php, php.module("gd").unwrap(), "8.4")
                .unwrap()
                .to_string(),
            "software.allow lacks php"
        );
        assert!(matches!(
            Policy::parse("policy:\n  software: { allow: [nginx, apache2] }\n"),
            Err(PolicyError::SoftwareName(name)) if name == "apache2"
        ));
        for text in [
            "software:\n",
            "software: {}\n",
            "software: { allow: [], deny: [] }\n",
        ] {
            assert!(
                matches!(
                    Policy::parse(&format!("policy:\n  {text}")),
                    Err(PolicyError::Parse(_))
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn mariadb_also_needs_its_service_and_its_client_in_the_policy() {
        let said = |tail: &str| {
            let policy = policy(tail);
            unserved(&policy, program("mariadb").unwrap()).map(|missing| missing.to_string())
        };
        let service = "  services: [mariadb]\n";
        let client = "  exec_allow: [{ mariadb: [mariadb, --batch] }]\n";
        assert_eq!(said(client).as_deref(), Some("services lacks mariadb"));
        assert_eq!(said(service).as_deref(), Some("exec_allow lacks mariadb"));
        assert_eq!(said(&[service, client].concat()), None);
        let bare = policy("  services: []\n");
        assert_eq!(unserved(&bare, program("nginx").unwrap()), None);
    }

    #[test]
    fn the_shipped_policy_names_every_program_and_its_packages_are_among_the_shipped_lists() {
        let text = include_str!("../../../../deploy/agent.yaml");
        let policy = Policy::parse(text).unwrap();
        let grant = Grant::of(&policy);
        assert!(matches!(grant, Grant::Named(_)));
        for program in &PROGRAMS {
            assert_eq!(grant.program(program), None, "{}", program.id);
            assert_eq!(unserved(&policy, program), None, "{}", program.id);
        }
        assert!(shipped(policy.allowed_packages()));
    }
}
