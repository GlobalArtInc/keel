use serde::Serialize;

use super::catalogue::{CONTAINERS, Kind, Module, Program};
use crate::ops::mariadb::server;
use crate::policy::Policy;

const SERVICES: &str = "services";
const EXEC_ALLOW: &str = "exec_allow";
const SOFTWARE_ALLOW: &str = "software.allow";
const SOFTWARE_DENY: &str = "software.deny";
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
const SIGNER: [&str; 1] = ["rspamd"];
const SHIPPED: [&[&[&str]]; 4] = [
    &[&FIRST],
    &[&FIRST, &BIND],
    &[&FIRST, &BIND, &PHP_MODULES],
    &[&FIRST, &BIND, &PHP_MODULES, &SIGNER],
];
const FIRST_PROGRAMS: [&str; 8] = [
    "nginx",
    "php",
    "vsftpd",
    "mariadb",
    "postgresql",
    "bind",
    "postfix",
    "dovecot",
];
const PROGRAMS_BEFORE_DENY: &[&[&str]] = &[&FIRST_PROGRAMS];
const PROGRAMS_WITH_DENY: &[&[&str]] = &[&FIRST_PROGRAMS, &[CONTAINERS]];

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Missing {
    key: &'static str,
    add: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    remove: Vec<String>,
}

impl Missing {
    fn lacks(key: &'static str, add: Vec<String>) -> Self {
        Self {
            key,
            add,
            remove: Vec::new(),
        }
    }
}

impl std::fmt::Display for Missing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.remove.is_empty() {
            write!(formatter, "{} lacks {}", self.key, self.add.join(", "))
        } else {
            write!(formatter, "{} names {}", self.key, self.remove.join(", "))
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Grant<'p> {
    denied: &'p [String],
    allowed: Allowed<'p>,
}

#[derive(Debug, PartialEq, Eq)]
enum Allowed<'p> {
    Named(&'p [String]),
    Whole,
    Packages(&'p [String]),
}

impl<'p> Grant<'p> {
    pub(crate) fn of(policy: &'p Policy) -> Self {
        let packages = policy.allowed_packages();
        let denied = policy.denied_software();
        let released = match denied {
            None => PROGRAMS_BEFORE_DENY,
            Some(_) => PROGRAMS_WITH_DENY,
        };
        let allowed = match policy.allowed_software() {
            Some(programs) if shipped(&[released], programs) => Allowed::Whole,
            Some(programs) => Allowed::Named(programs),
            None if shipped(&SHIPPED, packages) => Allowed::Whole,
            None => Allowed::Packages(packages),
        };
        Self {
            denied: denied.unwrap_or_default(),
            allowed,
        }
    }

    pub(crate) fn program(&self, program: &Program) -> Option<Missing> {
        self.denies(program).or_else(|| match self.allowed {
            Allowed::Whole => None,
            Allowed::Named(allowed) => named(allowed, program),
            Allowed::Packages(allowed) => lacking(
                allowed,
                program
                    .packages
                    .iter()
                    .map(|package| (*package).to_owned())
                    .collect(),
            ),
        })
    }

    pub(crate) fn module(
        &self,
        program: &Program,
        module: &Module,
        version: &str,
    ) -> Option<Missing> {
        self.denies(program).or_else(|| match self.allowed {
            Allowed::Whole => None,
            Allowed::Named(allowed) => named(allowed, program),
            Allowed::Packages(allowed) => lacking(allowed, vec![module.asked(version)]),
        })
    }

    fn denies(&self, program: &Program) -> Option<Missing> {
        let names = |id: &&String| *id == program.id || program.parts.contains(&id.as_str());
        let remove: Vec<String> = self.denied.iter().filter(names).cloned().collect();
        (!remove.is_empty()).then(|| Missing {
            key: SOFTWARE_DENY,
            add: Vec::new(),
            remove,
        })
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
        return Some(Missing::lacks(SERVICES, closed));
    }
    server::reachable(policy)
        .is_err()
        .then(|| Missing::lacks(EXEC_ALLOW, vec![server::CLIENT_ENTRY.to_owned()]))
}

fn named(allowed: &[String], program: &Program) -> Option<Missing> {
    let lacks = |id: &&str| !allowed.iter().any(|known| known == id);
    if !lacks(&program.id) {
        return None;
    }
    let whole = std::slice::from_ref(&program.id);
    let parts = match program.parts {
        [] => whole,
        parts => parts,
    };
    let add: Vec<String> = parts
        .iter()
        .filter(|id| lacks(id))
        .map(|id| (*id).to_owned())
        .collect();
    (!add.is_empty()).then(|| Missing::lacks(SOFTWARE_ALLOW, add))
}

fn lacking(allowed: &[String], mut packages: Vec<String>) -> Option<Missing> {
    packages.retain(|package| !allowed.contains(package));
    (!packages.is_empty()).then(|| Missing::lacks(PACKAGES_ALLOW, packages))
}

fn shipped(lists: &[&[&[&str]]], stated: &[String]) -> bool {
    lists.iter().any(|parts| {
        let listed = |name: &str| parts.iter().any(|part| part.contains(&name));
        stated.iter().all(|name| listed(name))
            && parts
                .iter()
                .flat_map(|part| part.iter())
                .all(|name| stated.iter().any(|known| known == name))
    })
}

#[cfg(test)]
mod tests {
    use super::super::catalogue::{GUARD, SSH, program, programs};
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
            assert_eq!(Grant::of(&policy).allowed, Allowed::Whole);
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
            assert!(matches!(Grant::of(policy).allowed, Allowed::Packages(_)));
        }
        let twice = policy(&list(&[&FIRST, &["curl"]]));
        assert_eq!(Grant::of(&twice).allowed, Allowed::Whole);
        assert!(matches!(
            Grant::of(&policy("  uid_range: { from: 1000, to: 2000 }\n")).allowed,
            Allowed::Packages([])
        ));
    }

    #[test]
    fn a_policy_shipped_before_the_signer_of_the_mail_allows_to_finish_the_mail() {
        let programs = PROGRAMS_WITH_DENY.concat().join(", ");
        let software = format!("  software: {{ allow: [{programs}], deny: [] }}\n");
        for older in &SHIPPED[..3] {
            for software in ["", &software] {
                let policy = policy(&(list(older) + software));
                assert!(!policy.allows_package(SIGNER[0]));
                assert_eq!(Grant::of(&policy).program(program("mail").unwrap()), None);
            }
        }
    }

    #[test]
    fn a_list_of_programs_that_was_shipped_allows_the_whole_catalogue_and_a_changed_one_its_names()
    {
        let containers = program(CONTAINERS).unwrap();
        let said = |tail: &str| {
            let policy = policy(tail);
            Grant::of(&policy)
                .program(containers)
                .map(|missing| missing.to_string())
        };
        let programs = |names: &[&str]| format!("allow: [{}]", names.join(", "));
        let software = |inside: &str| format!("  software: {{ {inside} }}\n");
        for (parts, deny) in [
            (PROGRAMS_BEFORE_DENY, ""),
            (PROGRAMS_WITH_DENY, ", deny: []"),
        ] {
            let mut reordered = parts.concat();
            reordered.reverse();
            let text = software(&(programs(&reordered) + deny));
            assert_eq!(Grant::of(&policy(&text)).allowed, Allowed::Whole, "{text}");
        }
        for changed in [
            programs(&FIRST_PROGRAMS[1..]),
            programs(&FIRST_PROGRAMS) + ", deny: []",
            programs(&FIRST_PROGRAMS) + ", deny: [php]",
            programs(&[]),
            programs(&["nginx"]),
        ] {
            assert_eq!(
                said(&software(&changed)).as_deref(),
                Some("software.allow lacks containers"),
                "{changed}"
            );
        }
        assert_eq!(said(&software(&programs(&["nginx", CONTAINERS]))), None);
    }

    #[test]
    fn a_denied_program_is_refused_whatever_else_the_policy_says() {
        let packages = list(SHIPPED[0]);
        for allowed in [
            "software: { deny: [containers, php] }".to_owned(),
            format!(
                "software: {{ allow: [{}], deny: [containers, php] }}",
                FIRST_PROGRAMS.join(", ")
            ),
            "software: { allow: [containers, php, nginx], deny: [containers, php] }".to_owned(),
        ] {
            let policy = policy(&format!("{packages}  {allowed}\n"));
            let grant = Grant::of(&policy);
            let php = program("php").unwrap();
            for missing in [
                grant.program(program(CONTAINERS).unwrap()),
                grant.program(php),
                grant.module(php, php.module("gd").unwrap(), "8.4"),
            ] {
                let missing = missing.expect("the denied program is refused");
                assert_eq!(missing.key, SOFTWARE_DENY, "{allowed}");
                assert!(missing.add.is_empty(), "{allowed}");
            }
            assert_eq!(grant.program(program("nginx").unwrap()), None, "{allowed}");
        }
        let denied = policy("  software: { deny: [containers] }\n");
        let missing = Grant::of(&denied).program(program(CONTAINERS).unwrap());
        assert_eq!(
            missing.unwrap().to_string(),
            "software.deny names containers"
        );
    }

    #[test]
    fn mail_is_allowed_and_denied_by_its_own_name_and_by_the_names_of_its_two_servers() {
        let mail = program("mail").unwrap();
        for (inside, expected) in [
            ("allow: [mail]", None),
            ("allow: [postfix, dovecot]", None),
            ("allow: [postfix]", Some("software.allow lacks dovecot")),
            (
                "allow: [nginx]",
                Some("software.allow lacks postfix, dovecot"),
            ),
            (
                "allow: [mail], deny: [dovecot]",
                Some("software.deny names dovecot"),
            ),
            (
                "allow: [postfix, dovecot], deny: [mail]",
                Some("software.deny names mail"),
            ),
        ] {
            let policy = policy(&format!("  software: {{ {inside} }}\n"));
            let missing = Grant::of(&policy).program(mail);
            let said = missing.map(|missing| missing.to_string());
            assert_eq!(said.as_deref(), expected, "{inside}");
        }
    }

    #[test]
    fn the_web_server_is_allowed_with_both_of_its_parts_and_denied_with_any() {
        let web = program("web").unwrap();
        for (inside, expected) in [
            ("allow: [nginx, php]", None),
            ("allow: [nginx]", Some("software.allow lacks php")),
            ("allow: [web], deny: [php]", Some("software.deny names php")),
        ] {
            let policy = policy(&format!("  software: {{ {inside} }}\n"));
            let missing = Grant::of(&policy).program(web);
            let said = missing.map(|missing| missing.to_string());
            assert_eq!(said.as_deref(), expected, "{inside}");
        }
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
            ["dovecot-imapd", "dovecot-lmtpd", "dovecot-flatcurve"]
        );
        assert_eq!(
            grant.program(program("mail").unwrap()).unwrap().to_string(),
            "packages.allow lacks postfix, dovecot-imapd, dovecot-lmtpd, dovecot-flatcurve, rspamd"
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
        assert!(matches!(
            Policy::parse("policy:\n  software: { deny: [apache2] }\n"),
            Err(PolicyError::SoftwareDenied(name)) if name == "apache2"
        ));
        for text in [
            "software:\n",
            "software: {}\n",
            "software: { deny: containers }\n",
            "software: { allow: [], denied: [] }\n",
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
    fn the_shipped_policy_allows_every_program_and_its_packages_are_among_the_shipped_lists() {
        let text = include_str!("../../../../deploy/agent.yaml");
        let policy = Policy::parse(text).unwrap();
        let grant = Grant::of(&policy);
        assert_eq!(grant.allowed, Allowed::Whole);
        for program in programs() {
            assert_eq!(grant.program(program), None, "{}", program.id);
            assert_eq!(unserved(&policy, program), None, "{}", program.id);
        }
        assert!(shipped(&SHIPPED, policy.allowed_packages()));
        let named = policy.allowed_software().unwrap();
        let unnamed: Vec<_> = programs()
            .filter(|program| program.parts.is_empty())
            .map(|program| program.id)
            .filter(|id| !named.iter().any(|name| name == id))
            .collect();
        let ours: &[&str] = match cfg!(feature = "access") {
            true => &[GUARD, SSH],
            false => &[GUARD],
        };
        assert_eq!(unnamed, ours, "an earlier release reads this file");
        assert!(policy.denied_software().is_some_and(<[String]>::is_empty));
        let shortened = text.replacen(", containers]", "]", 1);
        assert_ne!(shortened, text);
        let policy = Policy::parse(&shortened).unwrap();
        let missing = Grant::of(&policy).program(program(CONTAINERS).unwrap());
        assert_eq!(
            missing.unwrap().to_string(),
            "software.allow lacks containers"
        );
    }

    #[test]
    fn the_firewall_is_allowed_by_every_untouched_list_and_by_a_changed_one_that_names_it() {
        let guard = program(GUARD).unwrap();
        let eight = FIRST_PROGRAMS.join(", ");
        for (inside, expected) in [
            (format!("allow: [{eight}]"), None),
            (format!("allow: [{eight}, containers], deny: []"), None),
            ("allow: [nginx, guard], deny: []".to_owned(), None),
            (
                format!("allow: [{eight}], deny: []"),
                Some("software.allow lacks guard"),
            ),
            (
                format!("allow: [{eight}, containers], deny: [guard]"),
                Some("software.deny names guard"),
            ),
        ] {
            let policy = policy(&format!("  software: {{ {inside} }}\n"));
            let missing = Grant::of(&policy).program(guard);
            let said = missing.map(|missing| missing.to_string());
            assert_eq!(said.as_deref(), expected, "{inside}");
        }
    }
}
