use std::fs;
use std::os::unix::fs::MetadataExt;

use keel_guard_agent::{
    Arrival, Blocked, Blocks, BlocksState, Forwarded, Lacks, Refused, Source, TurnOn,
};
use keel_guard_rules::blocks::{Service, Settings};

use super::*;

const SCRIPT: &str = include_str!("nft.py");
const CLIENT: &str = r#"here=${0%/usr/*}
echo "client $*" >>"$here/log"
if [ "$1" = status ]; then
  jails=$(sed -n 's/^\[\(keel-guard-.*\)\]$/\1/p' "$here/etc/fail2ban/jail.d/keel-guard.conf" | paste -sd,)
  printf 'Status\n`- Jail list:\t%s\n' "$jails"
fi"#;
const UNITS: &str = r#"here=${0%/usr/*}
case "$*" in
  'is-active fail2ban.service') cat "$here/watching"; exit 0 ;;
  'show ssh.socket --property=ActiveState,Listen') echo ActiveState=inactive; exit 0 ;;
esac
echo "systemctl $*" >>"$here/log"
case "$1" in
  restart) echo active >"$here/watching" ;;
  disable) echo inactive >"$here/watching" ;;
esac"#;
const DEBIAN: &str = "ID=debian\nVERSION_ID=\"13\"\nPRETTY_NAME=\"Debian 13\"\n";
const JAIL: &str = "etc/fail2ban/jail.d/keel-guard.conf";
const DROP_IN: &str = "etc/dovecot/conf.d/90-keel-panel.conf";
const ADMIN: &str = "198.51.100.10";
const GUESSER: &str = "192.0.2.66";

struct Server {
    tree: Tree,
    _turn: MutexGuard<'static, ()>,
}

impl Server {
    fn new() -> Self {
        let _turn = turn();
        let tree = Tree::new();
        tree.put("etc/os-release", DEBIAN);
        tree.put("watching", "inactive\n");
        for folder in ["jail.d", "action.d", "filter.d"] {
            fs::create_dir_all(tree.at(&format!("etc/fail2ban/{folder}"))).unwrap();
        }
        tree.put("etc/fail2ban/jail.d/defaults-debian.conf", "");
        tree.program(SYSTEMCTL, UNITS);
        tree.program("usr/bin/fail2ban-client", CLIENT);
        tree.program("usr/bin/dpkg", "cat \"${0%/usr/*}/changed\" 2>/dev/null; :");
        tree.program(SSHD, "echo port 22; echo loglevel INFO");
        tree.program(NFT, "");
        tree.put(NFT, SCRIPT);
        tree.sockets("tcp", &["00000000:01BB 00000000:0000 0A 104"]);
        Self { tree, _turn }
    }

    fn blocks(&self) -> Blocks {
        let base = self.tree.base.path().canonicalize().unwrap();
        let owner = fs::metadata(&base).unwrap().uid();
        Blocks::new(self.tree.machine()).at(base.join("state"), owner)
    }

    fn on(&self) -> Result<(), Refused> {
        self.blocks().on(TurnOn {
            arrival: Some(through_the_web()),
            ..TurnOn::default()
        })
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.tree.at(path)).unwrap_or_default()
    }

    fn log(&self) -> String {
        let log = self.read("log");
        fs::write(self.tree.at("log"), "").unwrap();
        log
    }

    fn blocked(&self) -> Vec<String> {
        let listed = self.blocks().list("", 0, 10).unwrap();
        listed
            .rows
            .iter()
            .map(|row| row.network.to_string())
            .collect()
    }
}

fn through_the_web() -> Arrival {
    Arrival {
        peer: "127.0.0.1:40000".parse().unwrap(),
        forwarded: Some(Forwarded {
            address: ADMIN.parse().unwrap(),
            port: 443.try_into().unwrap(),
        }),
    }
}

fn ssh(server: &Server, address: &str) -> Result<Blocked, Refused> {
    let address = address.parse().unwrap();
    server.blocks().block(Service::Ssh, address, Some(5), None)
}

#[test]
fn turning_on_allows_the_administrator_first_and_turning_off_leaves_nothing() {
    let server = Server::new();
    assert_eq!(server.blocks().look(None).unwrap().state, BlocksState::Off);
    server.on().unwrap();
    assert!(server.read(JAIL).contains(&format!("::1 {ADMIN}/32\n")));
    assert!(
        server
            .log()
            .starts_with("systemctl enable fail2ban.service\nsystemctl restart")
    );
    let allowed = server.blocks().allowed(Some(through_the_web())).unwrap();
    assert_eq!(allowed.len(), 1);
    assert!(allowed[0].is_yours && allowed[0].source == Source::Person);
    let look = server.blocks().look(Some(through_the_web())).unwrap();
    assert_eq!(
        (look.state, look.services),
        (BlocksState::On, vec![Service::Ssh])
    );
    assert_eq!(ssh(&server, ADMIN).unwrap(), Blocked::Allowed);
    assert_eq!(ssh(&server, "127.0.0.1").unwrap(), Blocked::Own);
    assert_eq!(ssh(&server, GUESSER).unwrap(), Blocked::Done);
    assert_eq!(server.blocked(), [format!("{GUESSER}/32")]);
    server.blocks().off().unwrap();
    for path in [
        JAIL,
        "kernel.json",
        "state/state.json",
        "etc/fail2ban/action.d/keel-guard.conf",
    ] {
        assert!(!server.tree.at(path).exists(), "{path}");
    }
    assert!(
        server
            .log()
            .contains("systemctl disable --now fail2ban.service")
    );
    let refused = ssh(&server, GUESSER).unwrap_err();
    assert_eq!(refused.key(), "guard.refused.blocks_off");
}

#[test]
fn fail2ban_that_ran_before_runs_on_after_the_protection() {
    let server = Server::new();
    server.tree.put("watching", "active\n");
    server.on().unwrap();
    server.blocks().off().unwrap();
    let log = server.log();
    assert!(
        log.ends_with("client unban --all\nclient reload --restart --all\n"),
        "{log}"
    );
    assert!(!log.contains("systemctl"));
}

#[test]
fn a_state_nobody_can_read_still_lets_the_protection_be_turned_off() {
    let server = Server::new();
    server.on().unwrap();
    fs::write(server.tree.at("state/state.json"), "{").unwrap();
    let refused = server.blocks().look(None).unwrap_err();
    assert_eq!(refused.key(), "guard.refused.broken");
    server.blocks().off().unwrap();
    assert!(!server.tree.at(JAIL).exists() && !server.tree.at("kernel.json").exists());
    assert_eq!(server.blocks().look(None).unwrap().state, BlocksState::Off);
}

#[test]
fn without_an_address_or_beside_settings_of_root_nothing_is_changed() {
    let server = Server::new();
    let refused = server.blocks().on(TurnOn::default()).unwrap_err();
    assert_eq!(refused.key(), "guard.refused.blocks_no_entry");
    server.tree.put("etc/fail2ban/jail.local", "[sshd]\n");
    server
        .tree
        .put("etc/fail2ban/jail.d/mine.conf", "[nginx]\n");
    server
        .tree
        .put("changed", "??5??????  c /etc/fail2ban/jail.conf\n");
    let refused = server.on().unwrap_err();
    let files = ["jail.conf", "jail.d/mine.conf", "jail.local"];
    let files = files.map(|file| format!("/etc/fail2ban/{file}"));
    assert!(
        matches!(&refused, Refused::BlocksForeign(found) if *found == files),
        "{refused}"
    );
    let look = server.blocks().look(None).unwrap();
    assert_eq!((look.state, look.is_on), (BlocksState::Foreign, false));
    assert!(!server.tree.at(JAIL).exists() && !server.tree.at("kernel.json").exists());
    assert_eq!(server.log(), "");
}

#[test]
fn a_block_of_ipv6_is_its_whole_site_until_the_last_address_of_it_is_let_go() {
    let server = Server::new();
    server.on().unwrap();
    for address in ["2001:db8::1", "2001:db8::2"] {
        assert_eq!(ssh(&server, address).unwrap(), Blocked::Done);
    }
    assert_eq!(server.blocked(), ["2001:db8::/64"]);
    let blocks = server.blocks();
    let found = blocks.list("2001:db8::abcd", 0, 10).unwrap();
    assert_eq!((found.total, found.rows[0].attempts), (1, Some(5)));
    let ends = |address: &str| blocks.expired(Service::Ssh, address.parse().ok());
    ends("2001:db8::1").unwrap();
    assert_eq!(server.blocked().len(), 1);
    ends("2001:db8::2").unwrap();
    assert_eq!(server.blocked().len(), 0);
}

#[test]
fn an_address_is_let_go_by_a_person_and_by_the_allowlist_in_fail2ban_too() {
    let server = Server::new();
    server.on().unwrap();
    ssh(&server, GUESSER).unwrap();
    server.log();
    let blocks = server.blocks();
    let network = |text: &str| text.parse().unwrap();
    blocks
        .unblock(Service::Ssh, network("192.0.2.66/32"))
        .unwrap();
    assert!(
        server
            .log()
            .contains("client set keel-guard-ssh unbanip 192.0.2.66/32\n")
    );
    assert!(server.blocked().is_empty());
    assert!(
        blocks
            .unblock(Service::Ssh, network("192.0.2.0/24"))
            .is_err()
    );
    ssh(&server, GUESSER).unwrap();
    blocks
        .allow(network("192.0.2.0/24"), "office".to_owned())
        .unwrap();
    assert!(server.blocked().is_empty());
    assert!(
        server
            .log()
            .contains("client set keel-guard-ssh unbanip 192.0.2.0/24\n")
    );
    assert_eq!(ssh(&server, GUESSER).unwrap(), Blocked::Allowed);
    blocks.disallow(network("192.0.2.0/24")).unwrap();
    assert_eq!(ssh(&server, GUESSER).unwrap(), Blocked::Done);
    blocks.tune(Settings::new(3, 600, 600).unwrap()).unwrap();
    assert!(
        server
            .read(JAIL)
            .contains("maxretry = 6\nfindtime = 600\nbantime = 600\n")
    );
}

#[test]
fn a_table_that_is_gone_comes_back_with_the_allowlist_before_any_block() {
    let server = Server::new();
    server.on().unwrap();
    let flush = || fs::remove_file(server.tree.at("kernel.json")).unwrap();
    flush();
    assert_eq!(ssh(&server, GUESSER).unwrap(), Blocked::Done);
    assert!(server.read("kernel.json").contains(GUESSER));
    flush();
    server.log();
    let office = || Some(BTreeSet::from(["203.0.113.0/24".parse().unwrap()]));
    server.blocks().tend(office()).unwrap();
    assert!(server.tree.at("kernel.json").exists());
    assert!(server.log().starts_with("client reload --restart --all\n"));
    assert_eq!(ssh(&server, "203.0.113.9").unwrap(), Blocked::Allowed);
    server.blocks().tend(office()).unwrap();
    assert_eq!(server.log(), "");
    server.tree.put("watching", "inactive\n");
    let stopped = server.blocks().tend(None).unwrap_err();
    assert_eq!(stopped.key(), "guard.refused.blocks_stopped");
    assert_eq!(
        server.blocks().look(None).unwrap().state,
        BlocksState::Stopped
    );
}

#[test]
fn a_service_that_writes_no_refusals_is_named_and_not_protected() {
    let server = Server::new();
    server.tree.program("usr/sbin/dovecot", "");
    server.tree.program("usr/sbin/vsftpd", "");
    server
        .tree
        .program("usr/bin/doveconf", "cat \"${0%/usr/*}/doveconf\"");
    let mail = "auth_verbose = yes\n";
    server.tree.put("etc/vsftpd.conf", "listen=YES\n");
    let lacks = || {
        let look = server.blocks().look(None).unwrap();
        let unready = look.unready.iter().map(|one| one.lacks);
        (look.services, unready.collect::<Vec<_>>())
    };
    assert_eq!(
        lacks(),
        (vec![Service::Ssh], vec![Lacks::Foreign, Lacks::Foreign])
    );
    server.tree.put(DROP_IN, "service auth {\n}\n");
    server
        .tree
        .put("etc/vsftpd.conf", "pam_service_name=keel-panel-ftp\n");
    assert_eq!(lacks().1, [Lacks::Setup, Lacks::Setup]);
    server.tree.put(DROP_IN, mail);
    server.tree.put(
        "doveconf",
        "auth_verbose = yes\nlog_path = /var/log/dovecot.log\n",
    );
    let log = "pam_service_name=keel-panel-ftp\nxferlog_enable=YES\nsyslog_enable=";
    server.tree.put("etc/vsftpd.conf", &format!("{log}NO\n"));
    assert_eq!(lacks().1, [Lacks::Journal, Lacks::Journal]);
    server.tree.put("doveconf", mail);
    server
        .tree
        .put("etc/vsftpd.conf", &format!("{log}YES\nlisten_port=2121\n"));
    assert_eq!(lacks(), (Service::EVERY.to_vec(), Vec::new()));
    server.on().unwrap();
    assert!(server.read(JAIL).contains("[keel-guard-ftp]"));
}
