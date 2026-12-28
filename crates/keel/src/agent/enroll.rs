use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read};
use std::net::Ipv6Addr;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use keel_host_agent::{DEFAULT_TEMPLATES, DEFAULT_USER, Node, NodeError, host_name, os_name};
use keel_link::message::{Apply, Approved, EnrolRefusal, EnrolReply, Hidden, Kept};
use keel_link::node::{Address, EnrolError, apply};
use keel_link::pki::{Fingerprint, NodeKey, PkiError};
use keel_link::tls::Now;
use keel_types::Id;
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg, OFlag};
use nix::unistd::{User, geteuid};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::{Instant, sleep};

use super::console::{Site, Terminal, plain};
use super::identity::{Identity, IdentityError, Keeper, Lasting, place, read};
use super::link::{BOOT_ID, DEFAULT_STATE, NODE};
use crate::VERSION;
use crate::cli::EnrollArgs;
use crate::error::describe;
use crate::privileged::{
    self, Catalogue, DEFAULT_NODE, DEFAULT_POLICY, DEFAULT_SOCKET, DEFAULT_SYSTEMCTL, HostPolicy,
    PrivilegedError,
};

const ETC: &str = "/etc/keel";
const CONFIG: &str = "config.yaml";
const DRAFT: &str = "identity.pending.json";
const DRAFT_VERSION: u32 = 1;
const NODE_VERSION: u64 = 1;
const LINK_UNIT: &str = "keel-link.service";
const PRIVILEGED_UNIT: &str = "keel-privileged.service";
const HOME_MODE: u32 = 0o700;
const KEY_LIMIT: usize = 128;
const UNNAMED: &str = "unknown";
const HOLDS_WITHIN: Duration = Duration::from_secs(10);
const AGAIN: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, thiserror::Error)]
enum EnrollError {
    #[error(
        "--panel takes the address of the panel: a name or an address in brackets, a colon and a port, as in panel.example.com:1501"
    )]
    Address,
    #[error("--ca takes the fingerprint of the authority: sha256: and 64 hexadecimal digits")]
    Fingerprint,
    #[error(
        "{} is there, so this server runs a panel; a panel uses its own server without enrolling it", .0.display()
    )]
    Panel(PathBuf),
    #[error("another keel agent enroll is running on this server")]
    Busy,
    #[error(
        "this server is a node already; add --keep to enrol it again as the same node, with a key the panel made for that node"
    )]
    Enrolled,
    #[error(
        "--keep enrols the server again as the node it was, and it has no identity that says which one; add --as-new to make it a new node that leaves what the products keep here"
    )]
    NoFormer,
    #[error(
        "the products keep something on this server: {}. Remove it, or leave it as it is with --keep, or with --keep --as-new when this server has no identity", .0.join("; ")
    )]
    Held(Vec<String>),
    #[error("what the products keep on this server is not known: {0}")]
    Unknown(String),
    #[error("the user {DEFAULT_USER}, whom the link runs as, is not an account of this host")]
    NoUser,
    #[error("{} belongs to the uid {uid}, and it has to belong to {DEFAULT_USER} or to root", .path.display())]
    Owner { path: PathBuf, uid: u32 },
    #[error("there is no terminal to ask for the one-time key; give a file with it to --key-file")]
    NoKey,
    #[error(
        "this is not a one-time key; the panel shows one, NODE- and four groups of symbols, when it invites a node"
    )]
    BadKey,
    #[error(
        "{} is not a draft of an enrolment this version of Keel can go on with; remove it and enrol the server anew", .0.display()
    )]
    Draft(PathBuf),
    #[error("{}: {source}", .path.display())]
    File { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Node(#[from] NodeError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(
        "{0}. Move the file away and run the command again; a server without an identity comes back with --keep --as-new"
    )]
    Broken(IdentityError),
    #[error("the key pair of this server: {0}")]
    Key(#[from] PkiError),
    #[error(
        "{0}. Check --panel and --ca against the command the panel shows, and that the invitation is still open; the same command goes on from here"
    )]
    Panels(Box<EnrolError>),
    #[error("the panel did not let this server in: {}", words(.0))]
    Refused(EnrolRefusal),
    #[error("systemctl {args}: {detail}; the same command goes on from here")]
    Systemctl { args: String, detail: String },
}

#[derive(Deserialize, Serialize)]
struct Draft {
    version: u32,
    ca: String,
    #[serde(default)]
    written: bool,
    key: Option<Hidden>,
    approved: Option<Identity>,
}

struct Host<'a> {
    etc: PathBuf,
    state: PathBuf,
    boot: PathBuf,
    systemctl: PathBuf,
    owner: (u32, u32),
    terminal: &'a dyn Terminal,
    address: Box<dyn Fn(&str) -> Address + 'a>,
    now: Now,
}

pub(super) fn run(site: &Site<'_>, args: &EnrollArgs, catalogue: Catalogue) -> ExitCode {
    let enrolled =
        Host::new(site.terminal).and_then(|host| site.wait(host.enrol(args, || holds(catalogue))));
    match enrolled {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            site.terminal.complain(&plain(&format!("error: {error}")));
            ExitCode::FAILURE
        }
    }
}

fn holds(catalogue: Catalogue) -> Result<Vec<String>, PrivilegedError> {
    let host = HostPolicy {
        socket: Path::new(DEFAULT_SOCKET),
        policy: Path::new(DEFAULT_POLICY),
        node: Path::new(DEFAULT_NODE),
        user: DEFAULT_USER,
        templates: Path::new(DEFAULT_TEMPLATES),
        catalogue,
    };
    privileged::holds(host, HOLDS_WITHIN)
}

impl<'a> Host<'a> {
    fn new(terminal: &'a dyn Terminal) -> Result<Self, EnrollError> {
        let user = User::from_name(DEFAULT_USER)
            .map_err(|error| EnrollError::Unknown(error.to_string()))?
            .ok_or(EnrollError::NoUser)?;
        Ok(Self {
            etc: PathBuf::from(ETC),
            state: PathBuf::from(DEFAULT_STATE),
            boot: PathBuf::from(BOOT_ID),
            systemctl: PathBuf::from(DEFAULT_SYSTEMCTL),
            owner: (user.uid.as_raw(), user.gid.as_raw()),
            terminal,
            address: Box::new(|panel| Address::new(panel.to_owned())),
            now: Arc::new(SystemTime::now),
        })
    }

    async fn enrol(
        &self,
        args: &EnrollArgs,
        holds: impl FnOnce() -> Result<Vec<String>, PrivilegedError>,
    ) -> Result<(), EnrollError> {
        let panel = addressed(&args.panel)?;
        let authority: Fingerprint = args.ca.parse().map_err(|_| EnrollError::Fingerprint)?;
        let config = self.etc.join(CONFIG);
        if config.try_exists().map_err(at(&config))? {
            return Err(EnrollError::Panel(config));
        }
        let _alone = self.alone()?;
        let known = Node::load(&self.etc.join(NODE))?;
        let node = Node {
            version: NODE_VERSION,
            panel: panel.to_owned(),
            ca: format!("sha256:{authority}"),
            instance: None,
            node: None,
            release_key: known.and_then(|known| known.release_key),
        };
        let draft = match self.draft(&node.ca)? {
            Some(Draft { written: true, .. }) => match self.known()?.identity() {
                Some(identity) => return self.finish(&checked(&node, identity)?, identity.node),
                None => None,
            },
            Some(Draft {
                approved: Some(identity),
                ..
            }) => {
                self.say("The panel has approved this server already; its enrolment goes on.");
                return self.settle(node, identity);
            }
            draft => draft,
        };
        let kept = self.kept(args, holds)?;
        let invitation = self.invitation(args.key_file.as_deref())?;
        self.home()?;
        if !args.keep {
            self.describe(&node)?;
        }
        let key = match draft.and_then(|draft| draft.key) {
            Some(key) => NodeKey::from_pem(key.expose())?,
            None => NodeKey::generate()?,
        };
        let draft = Draft {
            version: DRAFT_VERSION,
            ca: node.ca.clone(),
            written: false,
            key: Some(Hidden::new(key.pem())),
            approved: None,
        };
        self.write(&draft)?;
        let boot = fs::read_to_string(&self.boot).map_err(at(&self.boot))?;
        let request = Apply {
            key: invitation,
            public_key: key.public_key().clone(),
            name: args
                .name
                .clone()
                .or_else(host_name)
                .unwrap_or_else(|| UNNAMED.to_owned()),
            os: os_name().unwrap_or_else(|| UNNAMED.to_owned()),
            version: VERSION.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            boot: boot.trim().to_owned(),
            time: 0,
            keep: kept,
        };
        let approved = self.approval(panel, authority, &request).await;
        if let Err(EnrollError::Refused(EnrolRefusal::Expired | EnrolRefusal::Rejected)) = approved
        {
            self.forget()?;
        }
        let identity = Identity::enrolled(&approved?, &key)?;
        checked(&node, &identity)?;
        self.write(&Draft {
            approved: Some(identity.clone()),
            ..draft
        })?;
        self.settle(node, identity)
    }

    fn kept(
        &self,
        args: &EnrollArgs,
        holds: impl FnOnce() -> Result<Vec<String>, PrivilegedError>,
    ) -> Result<Option<Kept>, EnrollError> {
        let keeper = self.known()?;
        if args.as_new {
            return Ok(None);
        }
        let former = keeper.identity();
        if args.keep {
            let former = former.ok_or(EnrollError::NoFormer)?;
            return Ok(Some(Kept {
                node: former.node.to_string(),
                instance: former.instance.to_string(),
            }));
        }
        if former.is_some() {
            return Err(EnrollError::Enrolled);
        }
        let held = holds().map_err(|error| EnrollError::Unknown(describe(&error)))?;
        if held.is_empty() {
            Ok(None)
        } else {
            Err(EnrollError::Held(held))
        }
    }

    async fn approval(
        &self,
        panel: &str,
        authority: Fingerprint,
        request: &Apply,
    ) -> Result<Approved, EnrollError> {
        let mut heard: Option<Instant> = None;
        let mut is_broken = false;
        loop {
            let asked = Apply {
                time: self.millis(),
                ..request.clone()
            };
            let mut replies = pin!(apply((self.address)(panel), authority, asked));
            let error = loop {
                match replies.next().await {
                    Some(Ok(EnrolReply::Waiting { .. })) => {
                        if heard.is_none() {
                            self.show(&request.public_key.fingerprint());
                        }
                        heard = Some(Instant::now());
                        is_broken = false;
                    }
                    Some(Ok(EnrolReply::Approved(approved))) => return Ok(approved),
                    Some(Ok(EnrolReply::Refused { reason })) => {
                        return Err(EnrollError::Refused(reason));
                    }
                    Some(Ok(EnrolReply::Unknown)) => {}
                    Some(Err(error)) => break error,
                    None => break EnrolError::Closed,
                }
            };
            let is_final = matches!(error, EnrolError::Installation | EnrolError::Approval(_));
            if is_final || heard.is_none_or(|heard| heard.elapsed() >= PATIENCE) {
                return Err(EnrollError::Panels(Box::new(error)));
            }
            if !is_broken {
                self.say(&format!("{error}; asking the panel again."));
                is_broken = true;
            }
            sleep(AGAIN).await;
        }
    }

    fn show(&self, fingerprint: &Fingerprint) {
        self.say("The panel has the request of this server. The fingerprint of its key is");
        self.say(&format!("  {}", fingerprint.short()));
        self.say(&format!("  sha256:{fingerprint}"));
        self.say(
            "Compare it with the one in the panel and approve the node there. This command waits.",
        );
    }

    fn settle(&self, node: Node, identity: Identity) -> Result<(), EnrollError> {
        let node = checked(&node, &identity)?;
        let number = identity.node;
        let mut keeper = self.known()?;
        let is_written = keeper
            .identity()
            .is_some_and(|present| present.has_key_of(&identity));
        if !is_written {
            keeper.replace(identity).map_err(at(&self.state))?;
        }
        self.write(&Draft {
            version: DRAFT_VERSION,
            ca: node.ca.clone(),
            written: true,
            key: None,
            approved: None,
        })?;
        self.start(&node)?;
        self.say(&format!(
            "This server is the node {number} now. keel agent status tells what became of the link."
        ));
        Ok(())
    }

    fn finish(&self, node: &Node, number: Id) -> Result<(), EnrollError> {
        self.start(node)?;
        self.say(&format!(
            "This server had the identity of the node {number} already, and its services were started. No one-time key was used and the panel was not asked."
        ));
        self.say(
            "keel agent status tells what became of the link. To use a new key, run the command once more with --keep.",
        );
        Ok(())
    }

    fn known(&self) -> Result<Keeper, EnrollError> {
        Keeper::open(&self.state).map_err(EnrollError::Broken)
    }

    fn start(&self, node: &Node) -> Result<(), EnrollError> {
        self.describe(node)?;
        for args in [
            ["restart", PRIVILEGED_UNIT],
            ["enable", LINK_UNIT],
            ["restart", LINK_UNIT],
        ] {
            self.systemctl(&args)?;
        }
        self.forget()
    }

    fn alone(&self) -> Result<Flock<File>, EnrollError> {
        let etc = File::open(&self.etc).map_err(at(&self.etc))?;
        Flock::lock(etc, FlockArg::LockExclusiveNonblock).map_err(|(_, error)| match error {
            Errno::EWOULDBLOCK => EnrollError::Busy,
            error => at(&self.etc)(error.into()),
        })
    }

    fn home(&self) -> Result<(), EnrollError> {
        let failed = || at(&self.state);
        match DirBuilder::new().mode(HOME_MODE).create(&self.state) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(failed()(error));
            }
            _ => {}
        }
        let home = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW).bits())
            .open(&self.state)
            .map_err(failed())?;
        let owner = home.metadata().map_err(failed())?.uid();
        let (uid, gid) = self.owner;
        if owner != uid {
            if owner != geteuid().as_raw() {
                return Err(EnrollError::Owner {
                    path: self.state.clone(),
                    uid: owner,
                });
            }
            fchown(&home, Some(uid), Some(gid)).map_err(failed())?;
        }
        home.set_permissions(Permissions::from_mode(HOME_MODE))
            .map_err(failed())?;
        home.sync_all().map_err(failed())?;
        if let Some(above) = self.state.parent() {
            File::open(above)
                .and_then(|above| above.sync_all())
                .map_err(at(above))?;
        }
        Ok(())
    }

    fn describe(&self, node: &Node) -> Result<(), EnrollError> {
        let content = format!(
            "version: {}\npanel: {}\nca: {}\ninstance: {}\nnode: {}\nrelease_key: {}\n",
            node.version,
            json!(node.panel),
            json!(node.ca),
            json!(node.instance),
            json!(node.node),
            json!(node.release_key),
        );
        place(&self.etc, NODE, content.as_bytes(), Lasting::Synced)
            .map_err(at(&self.etc.join(NODE)))
    }

    fn draft(&self, ca: &str) -> Result<Option<Draft>, EnrollError> {
        let path = self.state.join(DRAFT);
        let Some(content) = read(&self.state, &path)? else {
            return Ok(None);
        };
        match serde_json::from_slice::<Draft>(&content) {
            Ok(draft) if draft.version == DRAFT_VERSION => {
                Ok(Some(draft).filter(|draft| draft.ca == ca))
            }
            _ => Err(EnrollError::Draft(path)),
        }
    }

    fn write(&self, draft: &Draft) -> Result<(), EnrollError> {
        serde_json::to_vec(draft)
            .map_err(io::Error::from)
            .and_then(|content| place(&self.state, DRAFT, &content, Lasting::Synced))
            .map_err(at(&self.state.join(DRAFT)))
    }

    fn forget(&self) -> Result<(), EnrollError> {
        let path = self.state.join(DRAFT);
        fs::remove_file(&path)
            .and_then(|()| File::open(&self.state)?.sync_all())
            .map_err(at(&path))
    }

    fn invitation(&self, file: Option<&Path>) -> Result<Hidden, EnrollError> {
        let text = match file {
            Some(path) => {
                let mut text = String::new();
                File::open(path)
                    .and_then(|file| file.take(4 * KEY_LIMIT as u64).read_to_string(&mut text))
                    .map_err(at(path))?;
                text
            }
            None => self
                .terminal
                .ask("The one-time key the panel shows:")
                .ok_or(EnrollError::NoKey)?,
        };
        let key = text.trim();
        let is_key = (1..=KEY_LIMIT).contains(&key.len())
            && key.bytes().all(|symbol| symbol.is_ascii_graphic());
        if is_key {
            Ok(Hidden::new(key))
        } else {
            Err(EnrollError::BadKey)
        }
    }

    fn systemctl(&self, args: &[&str]) -> Result<(), EnrollError> {
        let failed = |detail| EnrollError::Systemctl {
            args: args.join(" "),
            detail,
        };
        let output = Command::new(&self.systemctl)
            .args(args)
            .output()
            .map_err(|error| failed(error.to_string()))?;
        if output.status.success() {
            return Ok(());
        }
        let told = String::from_utf8_lossy(&output.stderr);
        Err(failed(format!("{}, {}", output.status, told.trim())))
    }

    fn millis(&self) -> i64 {
        let since = (self.now)().duration_since(UNIX_EPOCH).unwrap_or_default();
        i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
    }

    fn say(&self, line: &str) {
        self.terminal.say(&plain(line));
    }
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> EnrollError {
    let path = path.to_owned();
    move |source| EnrollError::File { path, source }
}

fn checked(node: &Node, identity: &Identity) -> Result<Node, IdentityError> {
    let node = Node {
        instance: Some(identity.instance),
        node: Some(identity.node),
        ..node.clone()
    };
    identity.check(&node)?;
    identity.credentials()?;
    Ok(node)
}

fn addressed(text: &str) -> Result<&str, EnrollError> {
    let is_host = |host: &str| match host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        Some(address) => address.parse::<Ipv6Addr>().is_ok(),
        None => {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|symbol| symbol.is_ascii_alphanumeric() || b".-_".contains(&symbol))
        }
    };
    let is_port = |port: &str| {
        port.bytes().all(|digit| digit.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|port| port > 0)
    };
    text.rsplit_once(':')
        .filter(|(host, port)| is_host(host) && is_port(port))
        .map(|_| text)
        .ok_or(EnrollError::Address)
}

fn words(reason: &EnrolRefusal) -> &'static str {
    match reason {
        EnrolRefusal::Key => {
            "it did not make this key. Check the key, or invite the node again and use the new one"
        }
        EnrolRefusal::Used => "another server has used this key. Invite the node again",
        EnrolRefusal::Expired => "the invitation has run out. Invite the node again",
        EnrolRefusal::Rejected => {
            "the request was rejected, or the invitation was withdrawn. Invite the node again"
        }
        EnrolRefusal::Node => {
            "the invitation is for another node than the one this server was. Invite that node, or add --as-new if it was removed from the panel"
        }
        EnrolRefusal::Instance => {
            "this server was a node of another installation. Add --as-new to make it a new node of this one"
        }
        EnrolRefusal::Clock => {
            "the clocks of this server and of the panel are more than a minute apart. Set the time and run the same command again"
        }
        EnrolRefusal::Unfamiliar => "for a reason this version of Keel does not know",
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::net::{IpAddr, SocketAddr};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use async_trait::async_trait;
    use clap::Parser;
    use keel_link::message::{Beat, Hello};
    use keel_link::node::Change;
    use keel_link::panel::{Applied, Beaten, Gate, Greeting, Limits, Session, Shown, listen};
    use keel_link::pki::Authority;
    use keel_link::testing::Net;
    use keel_link::tls::PanelTls;
    use serde_json::Value;
    use tempfile::TempDir;
    use tokio::task::JoinHandle;

    use super::super::identity::FILE;
    use super::super::identity::tests::{
        INSTANCE, NODE as NUMBER, authority, identity, issued, on_disk,
    };
    use super::*;
    use crate::cli::{AgentAction, Cli, Command as Asked};

    const KEY: &str = "NODE-ABCD-EFGH-JKMN-PQRS";
    const PANEL: &str = "panel.example.net:1501";
    const CALLS: [&str; 3] = [
        "restart keel-privileged.service",
        "enable keel-link.service",
        "restart keel-link.service",
    ];

    type Answer = Box<dyn FnMut(&Apply) -> Applied + Send>;

    struct Desk {
        answer: Mutex<Answer>,
        asked: Mutex<Vec<Apply>>,
    }

    #[async_trait]
    impl Gate for Desk {
        fn enrolling(&self) -> bool {
            true
        }

        fn known(&self, _: IpAddr) -> bool {
            true
        }

        async fn greet(&self, _: Shown, _: &Hello) -> Greeting {
            Greeting::Ask
        }

        async fn beat(&self, _: &str, _: &Session, _: &Beat) -> Beaten {
            Beaten::NotRecorded
        }

        async fn facts(&self, _: &str, _: &Session, _: Value) {}

        async fn renewed(&self, _: &str, _: &Session, _: &str, _: &[u8]) -> Option<String> {
            None
        }

        async fn apply(&self, asked: Apply, _: SocketAddr) -> Applied {
            let answer = (*locked(&self.answer))(&asked);
            locked(&self.asked).push(asked);
            answer
        }

        fn opened(&self, _: &str, _: Session) {}

        fn closed(&self, _: &str, _: &Session, _: &str) {}
    }

    #[derive(Default)]
    struct Screen(RefCell<String>);

    impl Terminal for Screen {
        fn say(&self, line: &str) {
            self.0.borrow_mut().push_str(&format!("{line}\n"));
        }

        fn complain(&self, line: &str) {
            self.say(line);
        }

        fn ask(&self, question: &str) -> Option<String> {
            self.say(question);
            Some(format!(" {KEY}\n"))
        }
    }

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn approval(authority: &Authority, node: &str, asked: &Apply) -> Applied {
        let issued = authority.node(node, &asked.public_key, SystemTime::now());
        Applied::Approved(Approved {
            node: node.to_owned(),
            instance: INSTANCE.to_owned(),
            certificate: Hidden::new(issued.unwrap().certificate),
            authority: Hidden::new(authority.certificate_pem()),
        })
    }

    struct Office {
        dir: TempDir,
        net: Net,
        desk: Arc<Desk>,
        authority: Arc<Authority>,
        screen: Screen,
        listening: JoinHandle<()>,
        now: Now,
    }

    impl Drop for Office {
        fn drop(&mut self) {
            self.listening.abort();
        }
    }

    impl Office {
        fn open() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = |name: &str| dir.path().join(name);
            fs::create_dir(path("etc")).unwrap();
            fs::write(path("boot_id"), "boot 1\n").unwrap();
            fs::write(
                path("systemctl"),
                format!(
                    "#!/bin/sh\necho \"$*\" >> {0}/calls\n\
                     if [ \"$(cat {0}/fails 2>/dev/null)\" = \"$*\" ]; then echo no >&2; exit 1; fi\n",
                    dir.path().display()
                ),
            )
            .unwrap();
            fs::set_permissions(path("systemctl"), Permissions::from_mode(0o755)).unwrap();
            let (began, wall) = (Instant::now(), SystemTime::now());
            let now: Now = Arc::new(move || wall + began.elapsed());
            let authority = Arc::new(authority());
            let issuing = authority.clone();
            let desk = Arc::new(Desk {
                answer: Mutex::new(Box::new(move |asked: &Apply| {
                    approval(&issuing, NUMBER, asked)
                })),
                asked: Mutex::default(),
            });
            let net = Net::default();
            let listening = tokio::spawn(listen(
                net.listen(SocketAddr::from(([192, 0, 2, 1], 1501))),
                PanelTls::new(&authority, now.clone()).unwrap(),
                desk.clone(),
                Limits::default(),
            ));
            Self {
                dir,
                net,
                desk,
                authority,
                screen: Screen::default(),
                listening,
                now,
            }
        }

        fn answers(&self, answer: impl FnMut(&Apply) -> Applied + Send + 'static) {
            *locked(&self.desk.answer) = Box::new(answer);
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn ca(&self) -> String {
            format!("sha256:{}", self.authority.fingerprint())
        }

        async fn enrols_with(
            &self,
            ca: &str,
            flags: &[&str],
            holds: impl FnOnce() -> Result<Vec<String>, PrivilegedError>,
        ) -> Result<(), String> {
            let line = ["keel", "agent", "enroll", "--panel", PANEL, "--ca", ca];
            let cli = Cli::try_parse_from(line.iter().chain(flags)).unwrap();
            let Asked::Agent(agent) = cli.command else {
                panic!("another command");
            };
            let AgentAction::Enroll(args) = agent.action else {
                panic!("another action");
            };
            let meta = fs::metadata(self.dir.path()).unwrap();
            let host = Host {
                etc: self.path("etc"),
                state: self.path("state"),
                boot: self.path("boot_id"),
                systemctl: self.path("systemctl"),
                owner: (meta.uid(), meta.gid()),
                terminal: &self.screen,
                address: Box::new(|panel| {
                    let from = self.net.from(IpAddr::from([198, 51, 100, 1]));
                    Address::through(panel.to_owned(), from)
                }),
                now: self.now.clone(),
            };
            host.enrol(&args, holds)
                .await
                .map_err(|error| error.to_string())
        }

        async fn enrols(&self, flags: &[&str]) -> Result<(), String> {
            self.enrols_with(&self.ca(), flags, || Ok(Vec::new())).await
        }

        fn keys(&self) -> Vec<String> {
            let mut keys: Vec<String> = locked(&self.desk.asked)
                .iter()
                .map(|asked| asked.public_key.to_string())
                .collect();
            keys.dedup();
            keys
        }

        fn node(&self) -> Option<Node> {
            Node::load(&self.path("etc/node.yaml")).unwrap()
        }

        fn calls(&self) -> Vec<String> {
            let calls = fs::read_to_string(self.path("calls")).unwrap_or_default();
            calls.lines().map(str::to_owned).collect()
        }

        fn was_a_node(&self) -> Value {
            fs::create_dir(self.path("state")).unwrap();
            let mut keeper = Keeper::open(&self.path("state")).unwrap();
            keeper.replace(identity(&self.authority)).unwrap();
            fs::write(
                self.path("etc/node.yaml"),
                format!(
                    "version: 1\npanel: old.example.net:1501\nca: {}\ninstance: {INSTANCE}\nnode: {NUMBER}\nrelease_key: /etc/keel/rehearsal.pub\n",
                    self.ca()
                ),
            )
            .unwrap();
            on_disk(&self.path("state"))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_becomes_a_node_once_it_is_approved_and_keeps_the_key_of_the_panel_nowhere() {
        let office = Office::open();
        let issuing = office.authority.clone();
        let file = office.path("etc/node.yaml");
        let mut asked_before = 0;
        office.answers(move |asked| {
            asked_before += 1;
            let node = Node::load(&file).unwrap().unwrap();
            assert_eq!((node.instance, node.node), (None, None));
            if asked_before < 3 {
                Applied::Waiting
            } else {
                approval(&issuing, NUMBER, asked)
            }
        });
        office.enrols(&["--name", "alpha"]).await.unwrap();
        {
            let asked = &locked(&office.desk.asked)[0];
            assert_eq!(asked.key.expose(), KEY);
            assert_eq!((&*asked.name, &*asked.boot), ("alpha", "boot 1"));
            assert!(asked.keep.is_none());
            let said = office.screen.0.borrow();
            assert!(said.contains(&asked.public_key.fingerprint().short()));
            assert!(said.contains(NUMBER) && !said.contains(KEY), "{said}");
        }
        let node = office.node().unwrap();
        assert_eq!((&*node.panel, node.ca.clone()), (PANEL, office.ca()));
        assert_eq!(node.node.unwrap().to_string(), NUMBER);
        let state = office.path("state");
        let kept = Keeper::open(&state).unwrap();
        kept.identity().unwrap().check(&node).unwrap();
        let kept = on_disk(&state);
        assert_eq!(
            (&kept["session"], &kept["term"], &kept["proof"]),
            (&json!(0), &json!(0), &Value::Null)
        );
        assert!(!kept.to_string().contains(KEY));
        let mode = |name: &str| fs::metadata(office.path(name)).unwrap().mode() & 0o7777;
        assert_eq!(
            (
                mode("state"),
                mode("state/identity.json"),
                mode("etc/node.yaml")
            ),
            (0o700, 0o600, 0o600)
        );
        assert!(!state.join(DRAFT).exists());
        assert_eq!(office.calls(), CALLS);
        let again = office.enrols(&[]).await.unwrap_err();
        assert!(again.contains("a node already"), "{again}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_command_goes_on_where_it_was_cut_off_with_the_same_key_pair() {
        for fails in CALLS {
            let office = Office::open();
            fs::write(office.path("fails"), fails).unwrap();
            let error = office.enrols(&[]).await.unwrap_err();
            assert!(error.contains(fails) && error.contains("no"), "{error}");
            let state = office.path("state");
            let mut link = Keeper::open(&state).unwrap();
            let proof = Hidden::new("0.proof");
            link.change(Change::Session { number: 5, proof }).unwrap();
            let (key, certificate) = issued(&office.authority);
            for change in [
                Change::Renewing(Hidden::new(key)),
                Change::Renewed(Hidden::new(certificate)),
                Change::Switched,
            ] {
                link.change(change).unwrap();
            }
            let renewed = fs::read(state.join(FILE)).unwrap();
            let draft = fs::read_to_string(state.join(DRAFT)).unwrap();
            assert!(!draft.contains("PRIVATE"), "{draft}");
            let asked = locked(&office.desk.asked).len();
            fs::remove_file(office.path("fails")).unwrap();
            office.enrols(&[]).await.unwrap();
            assert_eq!(locked(&office.desk.asked).len(), asked);
            assert_eq!(fs::read(state.join(FILE)).unwrap(), renewed);
            assert!(office.screen.0.borrow().contains("once more with --keep"));
            assert!(!state.join(DRAFT).exists());
            assert!(office.calls().ends_with(&CALLS.map(str::to_owned)));
        }

        let office = Office::open();
        office.answers(|_| Applied::Refused(EnrolRefusal::Clock));
        let refused = office.enrols(&[]).await.unwrap_err();
        assert!(refused.contains("clocks"), "{refused}");
        let (net, issuing) = (office.net.clone(), office.authority.clone());
        let mut asked_before = 0;
        office.answers(move |asked| {
            asked_before += 1;
            match asked_before {
                1 => Applied::Waiting,
                2 => {
                    net.cables().last().unwrap().cut();
                    Applied::Waiting
                }
                _ => approval(&issuing, NUMBER, asked),
            }
        });
        office.enrols(&[]).await.unwrap();
        assert_eq!(office.keys().len(), 1);
        assert!(office.screen.0.borrow().contains("asking the panel again"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_is_over_takes_its_key_pair_with_it() {
        let office = Office::open();
        for reason in [EnrolRefusal::Expired, EnrolRefusal::Rejected] {
            office.answers(move |_| Applied::Refused(reason));
            office.enrols(&[]).await.unwrap_err();
            assert!(!office.path("state").join(DRAFT).exists());
        }
        assert_eq!(office.keys().len(), 2);
        assert!(!office.path("state").join(FILE).exists());
        assert!(office.calls().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_key_goes_to_the_named_authority_alone_and_a_server_in_use_is_left_as_it_is() {
        let office = Office::open();
        let other = format!("sha256:{}", authority().fingerprint());
        let error = office
            .enrols_with(&other, &[], || Ok(Vec::new()))
            .await
            .unwrap_err();
        assert!(error.contains("Check --panel and --ca"), "{error}");
        assert!(locked(&office.desk.asked).is_empty());
        assert!(!office.path("state").join(FILE).exists());

        let office = Office::open();
        let ca = office.ca();
        let held = || Ok(vec!["vm: 3 machines".to_owned(), "dns: a zone".to_owned()]);
        let error = office.enrols_with(&ca, &[], held).await.unwrap_err();
        assert!(error.contains("vm: 3 machines; dns: a zone"), "{error}");
        let error = office.enrols(&["--keep"]).await.unwrap_err();
        assert!(error.contains("--as-new"), "{error}");
        fs::write(office.path("key"), "two words").unwrap();
        let file = office.path("key").display().to_string();
        let error = office.enrols(&["--key-file", &file]).await.unwrap_err();
        assert!(!error.contains("two words"), "{error}");
        let alone = File::open(office.path("etc")).unwrap();
        let alone = Flock::lock(alone, FlockArg::LockExclusive).map_err(|(_, error)| error);
        let error = office.enrols(&[]).await.unwrap_err();
        assert!(error.contains("another keel agent enroll"), "{error}");
        drop(alone);
        fs::write(office.path("etc/config.yaml"), "").unwrap();
        let error = office.enrols(&["--keep", "--as-new"]).await.unwrap_err();
        assert!(error.contains("runs a panel"), "{error}");
        assert!(office.node().is_none() && !office.path("state").exists());
        assert!(locked(&office.desk.asked).is_empty());

        let office = Office::open();
        office.was_a_node();
        fs::write(office.path("state").join(FILE), "{").unwrap();
        let error = office.enrols(&["--keep", "--as-new"]).await.unwrap_err();
        assert!(error.contains("Move the file away"), "{error}");
        assert!(locked(&office.desk.asked).is_empty());
        assert!(!office.path("state").join(DRAFT).exists());
    }

    #[tokio::test(start_paused = true)]
    async fn a_node_that_comes_back_names_itself_and_changes_nothing_before_it_is_approved() {
        let another = Id::generate().to_string();
        let returns: [(&[&str], &str); 2] =
            [(&["--keep"], NUMBER), (&["--keep", "--as-new"], &another)];
        for (flags, number) in returns {
            let office = Office::open();
            let former = office.was_a_node();
            let (issuing, before) = (office.authority.clone(), office.node());
            let (etc, state) = (office.path("etc/node.yaml"), office.path("state"));
            let (was, comes) = (former.clone(), number.to_owned());
            office.answers(move |asked| {
                assert_eq!(Node::load(&etc).unwrap(), before);
                assert_eq!(on_disk(&state), was);
                approval(&issuing, &comes, asked)
            });
            let ca = office.ca();
            office
                .enrols_with(&ca, flags, || panic!("the products were asked"))
                .await
                .unwrap();
            let named = locked(&office.desk.asked)[0].keep.clone();
            let itself = Kept {
                node: NUMBER.to_owned(),
                instance: INSTANCE.to_owned(),
            };
            assert_eq!(named, (flags.len() == 1).then_some(itself));
            let now = on_disk(&office.path("state"));
            assert_eq!((&now["node"], &now["session"]), (&json!(number), &json!(0)));
            assert!(now["proof"].is_null() && now["current"] != former["current"]);
            let node = office.node().unwrap();
            assert_eq!(
                (&*node.panel, node.node.unwrap().to_string()),
                (PANEL, number.to_owned())
            );
            assert_eq!(
                node.release_key,
                Some(PathBuf::from("/etc/keel/rehearsal.pub"))
            );
        }
    }

    #[test]
    fn the_command_takes_no_key_and_only_an_address_with_a_port() {
        let parsed = |flags: &[&str]| {
            let line = ["keel", "agent", "enroll", "--panel", PANEL, "--ca", "x"];
            Cli::try_parse_from(line.iter().chain(flags)).is_ok()
        };
        assert!(parsed(&["--keep", "--as-new"]));
        assert!(!parsed(&["--as-new"]));
        assert!(!parsed(&["--key", KEY]) && !parsed(&[KEY]));
        for good in [PANEL, "192.0.2.1:1", "[2001:db8::1]:65535"] {
            assert!(addressed(good).is_ok(), "{good}");
        }
        for wrong in [
            "",
            "panel.example.net",
            ":1501",
            "panel:0",
            "panel:+1",
            "panel:65536",
            "2001:db8::1:1501",
            "[panel]:1501",
            "a b:1501",
            "panel\n:1501",
        ] {
            assert!(addressed(wrong).is_err(), "{wrong:?}");
        }
    }
}
