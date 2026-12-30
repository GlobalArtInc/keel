use std::path::{Path, PathBuf};

use chrono::Utc;

use super::end;
use crate::accounts::{Expiry, User};
use crate::ops::Call;
use crate::ops::homedir::Root;
use crate::ops::user::inside;
use crate::protocol::{ERROR_NOT_FOUND, ERROR_UNAVAILABLE, Failure};

const DAY: i64 = 24 * 60 * 60;
const SHELL: &str = "/bin/sh";
const PATH: &str = "/usr/local/bin:/usr/bin:/bin";
const LANG: &str = "C.UTF-8";
const VARIABLES: [&str; 6] = ["HOME", "USER", "LOGNAME", "SHELL", "PATH", "LANG"];

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Account {
    pub(super) name: String,
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) home: PathBuf,
}

impl Account {
    pub(super) fn admitted(call: &Call<'_>, name: &str) -> Result<Self, Failure> {
        let user = found(call, name)?;
        open(call, name)?;
        Self::at_home(call, user)
    }

    pub(super) fn known(call: &Call<'_>, name: &str) -> Result<Self, Failure> {
        Self::at_home(call, found(call, name)?)
    }

    fn at_home(call: &Call<'_>, user: User) -> Result<Self, Failure> {
        let home = home(call, &user)?;
        Ok(Self {
            name: user.name,
            uid: user.uid,
            gid: user.gid,
            home,
        })
    }

    pub(super) fn environment(&self) -> [(&'static str, String); 6] {
        let [home, user, logname, shell, path, lang] = VARIABLES;
        [
            (home, self.home.display().to_string()),
            (user, self.name.clone()),
            (logname, self.name.clone()),
            (shell, SHELL.to_owned()),
            (path, PATH.to_owned()),
            (lang, LANG.to_owned()),
        ]
    }
}

pub(super) fn sets(variable: &str) -> bool {
    VARIABLES.contains(&variable)
}

pub(super) fn is_ours(call: &Call<'_>, name: &str) -> Result<bool, Failure> {
    let Some(range) = call.policy.uid_range() else {
        return Ok(false);
    };
    if call.account_name(name).is_err() {
        return Ok(false);
    }
    let user = call.accounts().user(name)?;
    Ok(user.is_some_and(|user| user.name == name && range.contains(user.uid)))
}

fn found(call: &Call<'_>, name: &str) -> Result<User, Failure> {
    call.account_name(name)?;
    let range = call.uid_range()?;
    let user = call
        .accounts()
        .user(name)?
        .filter(|user| user.name == name)
        .ok_or_else(|| {
            Failure::new(
                ERROR_NOT_FOUND,
                format!("{name} is not an account of this host"),
            )
        })?;
    call.ours(range, &user, name)?;
    inside(range, user.gid, name)?;
    Ok(user)
}

fn open(call: &Call<'_>, name: &str) -> Result<(), Failure> {
    let today = Utc::now().timestamp().div_euclid(DAY);
    match call.accounts().expiry(name)? {
        Some(Expiry::Never) => Ok(()),
        Some(Expiry::Day(day)) if today < i64::from(day) => Ok(()),
        Some(Expiry::Day(_)) => Err(Failure::policy(format!(
            "the account {name} is closed: it is suspended, waits for its deletion or has expired"
        ))),
        None => Err(Failure::new(
            ERROR_UNAVAILABLE,
            format!("this host does not tell whether the account {name} is closed"),
        )),
    }
}

fn home(call: &Call<'_>, user: &User) -> Result<PathBuf, Failure> {
    let refused = |detail: &str| {
        Failure::policy(format!(
            "the home {:?} of {} is refused: {detail}",
            user.home, user.name
        ))
    };
    let stated = Path::new(&user.home);
    let (Some(above), Some(name)) = (
        stated.parent(),
        stated.file_name().and_then(|name| name.to_str()),
    ) else {
        return Err(refused("it is not a directory of a home root"));
    };
    let home = above.join(name);
    if !end::nameable(&home) {
        return Err(refused(
            "it carries whitespace, a quote, a backslash, %, $ or a control character, and a service of systemd names it",
        ));
    }
    for root in &call.naming.home_roots {
        let dir = call.root_dir(root)?;
        if above != dir && call.policy.root(root) != Some(above) {
            continue;
        }
        let Some(held) = Root::open_if_safe(&dir)? else {
            return Err(refused(
                "its home root belongs to another account than the agent or lets others write to it",
            ));
        };
        return if held.owned_by(name, user.uid)? {
            Ok(home)
        } else {
            Err(refused(
                "it is not a directory the account owns, or is a link",
            ))
        };
    }
    Err(refused("it does not lie directly in a home root"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;
    use crate::ops::Context;
    use crate::policy::Policy;
    use crate::protocol::{ERROR_EXEC_FAILED, ERROR_POLICY};
    use crate::stub::write_tool;

    const OPEN: &str = "alice:!:20000:0:99999:7:::";

    struct Host {
        dir: tempfile::TempDir,
        uid: u32,
    }

    impl Host {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let host = Self {
                uid: fs::metadata(dir.path()).unwrap().uid(),
                dir,
            };
            fs::create_dir_all(host.root().join("homes/alice")).unwrap();
            fs::set_permissions(host.root().join("homes"), fs::Permissions::from_mode(0o755))
                .unwrap();
            write_tool(
                &host.root().join("getent"),
                &format!(
                    "#!/bin/sh\nline=$(cat \"{root}/$1\") || exit 1\n[ -n \"$line\" ] || exit 2\necho \"$line\"\n",
                    root = host.root().display()
                ),
            );
            host.tells(&host.line("alice", host.uid, host.uid, "homes/alice"), OPEN);
            host
        }

        fn root(&self) -> PathBuf {
            self.dir.path().canonicalize().unwrap()
        }

        fn line(&self, name: &str, uid: u32, gid: u32, home: &str) -> String {
            let home = self.root().join(home);
            format!("{name}:x:{uid}:{gid}::{}:/usr/sbin/nologin", home.display())
        }

        fn tells(&self, passwd: &str, shadow: &str) {
            fs::write(self.root().join("passwd"), passwd).unwrap();
            fs::write(self.root().join("shadow"), shadow).unwrap();
        }

        fn admitted(&self, name: &str) -> Result<Account, Failure> {
            self.admitted_to("panel", name)
        }

        fn known(&self, name: &str) -> Result<Account, Failure> {
            self.asked("panel", |call| Account::known(call, name))
        }

        fn admitted_to(&self, product: &str, name: &str) -> Result<Account, Failure> {
            self.asked(product, |call| Account::admitted(call, name))
        }

        fn owns(&self, name: &str) -> bool {
            self.asked("panel", |call| is_ours(call, name)).unwrap()
        }

        fn asked<T>(
            &self,
            product: &str,
            ask: impl FnOnce(&Call<'_>) -> Result<T, Failure>,
        ) -> Result<T, Failure> {
            let policy = Policy::parse(&format!(
                "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  file_roots: {{ homes: {root}/homes }}\n  products:\n    panel: {{ names: bare, home_roots: [homes] }}\n    dns: {{ user_prefix: dn_ }}\n  tools: {{ getent: {root}/getent }}\n",
                root = self.root().display()
            ))
            .unwrap()
            .allotting(self.uid, self.uid + 9);
            let context = Context::new(policy, 0, PathBuf::new());
            ask(&context.call(product).unwrap())
        }

        fn refuses(&self, name: &str) -> &'static str {
            let failure = self.admitted(name).unwrap_err();
            [
                ERROR_POLICY,
                ERROR_NOT_FOUND,
                ERROR_UNAVAILABLE,
                ERROR_EXEC_FAILED,
            ]
            .into_iter()
            .find(|key| *key == failure.key)
            .unwrap_or_else(|| panic!("{failure:?}"))
        }
    }

    #[test]
    fn an_account_is_what_the_host_says_and_only_an_open_one_of_the_product_is_admitted() {
        let host = Host::new();
        let (uid, alice) = (host.uid, "homes/alice");
        assert_eq!(
            host.admitted("alice").unwrap(),
            Account {
                name: "alice".to_owned(),
                uid,
                gid: uid,
                home: host.root().join(alice),
            }
        );
        for name in ["root;id", "-alice", "dn_alice", "keel", ""] {
            assert_eq!(host.refuses(name), ERROR_POLICY, "{name}");
        }
        let line = host.line("alice", uid, uid, alice);
        let tomorrow = Utc::now().timestamp().div_euclid(DAY) + 1;
        host.tells(&line, &format!("alice:!:20000:0:99999:7::{tomorrow}:"));
        host.admitted("alice").unwrap();
        for (passwd, shadow, key) in [
            ("", OPEN, ERROR_NOT_FOUND),
            (
                host.line("bob", uid, uid, alice).as_str(),
                OPEN,
                ERROR_NOT_FOUND,
            ),
            (&host.line("alice", 0, uid, alice), OPEN, ERROR_POLICY),
            (
                &host.line("alice", uid + 10, uid, alice),
                OPEN,
                ERROR_POLICY,
            ),
            (
                &host.line("alice", uid, uid + 10, alice),
                OPEN,
                ERROR_POLICY,
            ),
            (&line, "alice:!:20000:0:99999:7::1:", ERROR_POLICY),
            (&line, "alice:!:20000:0:99999:7::0:", ERROR_POLICY),
            (
                &line,
                &format!("alice:!:20000:0:99999:7::{}:", tomorrow - 1),
                ERROR_POLICY,
            ),
            (&line, "alice:!:20000:0:99999:7::soon:", ERROR_UNAVAILABLE),
            (&line, "bob:!:20000:0:99999:7:::", ERROR_UNAVAILABLE),
            (&line, "", ERROR_UNAVAILABLE),
        ] {
            host.tells(passwd, shadow);
            assert_eq!(host.refuses("alice"), key, "{passwd} {shadow}");
            let is_known = host.known("alice").is_ok();
            assert_eq!(is_known, passwd == line, "{passwd} {shadow}");
        }
        host.tells(&line, OPEN);
        fs::remove_file(host.root().join("shadow")).unwrap();
        let failure = host.admitted("alice").unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert!(!failure.detail.contains("shadow"), "{}", failure.detail);
    }

    #[test]
    fn a_name_is_of_the_product_when_its_rule_takes_it_and_the_uid_lies_in_the_range() {
        let host = Host::new();
        for (name, uid, gid, is_ours) in [
            ("alice", host.uid, host.uid, true),
            ("alice", host.uid, host.uid + 10, true),
            ("alice", host.uid + 10, host.uid, false),
            ("dn_alice", host.uid, host.uid, false),
            ("Alice", host.uid, host.uid, false),
        ] {
            host.tells(&host.line(name, uid, gid, "elsewhere"), "");
            assert_eq!(host.owns(name), is_ours, "{name} {uid} {gid}");
        }
        host.tells("", "");
        assert!(!host.owns("alice"));
        fs::remove_file(host.root().join("passwd")).unwrap();
        let told = host.asked("panel", |call| is_ours(call, "alice"));
        assert_eq!(told.unwrap_err().key, ERROR_EXEC_FAILED);
    }

    #[test]
    fn the_primary_group_lies_in_the_range_for_a_product_that_knows_its_accounts_by_a_prefix_too() {
        let host = Host::new();
        for (gid, reason) in [
            (host.uid + 10, "outside the uid_range"),
            (host.uid, "home root"),
        ] {
            host.tells(
                &host.line("dn_alice", host.uid, gid, "homes/alice"),
                "dn_alice:!:20000:0:99999:7:::",
            );
            let failure = host.admitted_to("dns", "dn_alice").unwrap_err();
            assert_eq!(failure.key, ERROR_POLICY);
            assert!(failure.detail.contains(reason), "{}", failure.detail);
        }
    }

    #[test]
    fn a_home_that_is_a_link_lies_elsewhere_or_belongs_to_another_admits_nobody() {
        let host = Host::new();
        let homes = host.root().join("homes");
        fs::create_dir_all(homes.join("alice/deeper")).unwrap();
        fs::create_dir(homes.join("a b")).unwrap();
        fs::write(homes.join("file"), "").unwrap();
        symlink(homes.join("alice"), homes.join("link")).unwrap();
        for home in [
            "homes",
            "homes/alice/deeper",
            "homes/alice/..",
            "homes/alice/../alice",
            "homes/link",
            "homes/file",
            "homes/a b",
            "homes/absent",
            "elsewhere/alice",
        ] {
            host.tells(&host.line("alice", host.uid, host.uid, home), OPEN);
            assert_eq!(host.refuses("alice"), ERROR_POLICY, "{home}");
            assert!(host.known("alice").is_err(), "{home}");
            assert!(host.owns("alice"), "{home}");
        }
        host.tells(
            &host.line("alice", host.uid + 1, host.uid, "homes/alice"),
            OPEN,
        );
        assert_eq!(host.refuses("alice"), ERROR_POLICY);
        host.tells(&host.line("alice", host.uid, host.uid, "homes/alice"), OPEN);
        host.admitted("alice").unwrap();
        fs::set_permissions(&homes, fs::Permissions::from_mode(0o775)).unwrap();
        assert_eq!(host.refuses("alice"), ERROR_POLICY);
    }
}
