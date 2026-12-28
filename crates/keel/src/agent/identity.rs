use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, fchown};
use std::path::{Path, PathBuf};

use keel_host_agent::Node;
use keel_link::message::{Approved, Hidden};
use keel_link::node::{Change, Credentials, Next};
use keel_link::pki::{Fingerprint, NodeKey, PkiError};
use keel_link::tls::{self, NodeTls, TlsError};
use keel_types::Id;
use nix::fcntl::{Flock, FlockArg, OFlag};
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};

pub(super) const FILE: &str = "identity.json";
const VERSION: u32 = 1;
const MODE: u32 = 0o600;
const OTHERS: u32 = 0o077;
const LIMIT: u64 = 64 * 1024;
const LARGEST: i64 = (1 << 53) - 1;
const PROOF_LIMIT: usize = 256;

#[derive(Debug, thiserror::Error)]
pub(super) enum IdentityError {
    #[error("{path}, the identity of this node, could not be read: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error(
        "{path}, the identity of this node, has to be a file of the owner of its directory that nobody else may read"
    )]
    Exposed { path: PathBuf },
    #[error("{path}, the identity of this node, is not valid: line {line}, column {column}")]
    Parse {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    #[error(
        "{path}, the identity of this node, is of the version {version}, and this version of Keel reads the version {VERSION} alone"
    )]
    Version { path: PathBuf, version: u32 },
    #[error("the term, the number of the session or its proof in the identity is out of bounds")]
    Bounds,
    #[error("the fingerprint of the authority in node.yaml or the root in the identity: {0}")]
    Authority(#[from] PkiError),
    #[error(
        "node.yaml trusts the authority {trusted}, and the identity of this node was issued by {root}; enrol the node again or put the former node.yaml back"
    )]
    Root {
        trusted: Fingerprint,
        root: Fingerprint,
    },
    #[error("node.yaml names another {0} than the identity of this node")]
    Number(&'static str),
    #[error("the panel approved this server under a number of the {0} that is not one")]
    Approved(&'static str),
    #[error("the certificate this node shows cannot be used: {0}")]
    Certificate(#[from] TlsError),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Identity {
    pub(super) version: u32,
    pub(super) instance: Id,
    pub(super) node: Id,
    pub(super) term: i64,
    pub(super) session: i64,
    pub(super) proof: Option<Hidden>,
    pub(super) root: String,
    pub(super) current: Current,
    pub(super) next: Option<Successor>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Current {
    pub(super) key: Hidden,
    pub(super) certificate: Hidden,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Successor {
    pub(super) key: Hidden,
    pub(super) certificate: Option<Hidden>,
}

#[derive(Deserialize)]
struct Versioned {
    version: u32,
}

impl Identity {
    pub(super) fn enrolled(approved: &Approved, key: &NodeKey) -> Result<Self, IdentityError> {
        let number = |text: &str, what| text.parse().map_err(|_| IdentityError::Approved(what));
        Ok(Self {
            version: VERSION,
            instance: number(&approved.instance, "installation")?,
            node: number(&approved.node, "node")?,
            term: 0,
            session: 0,
            proof: None,
            root: approved.authority.expose().to_owned(),
            current: Current {
                key: Hidden::new(key.pem()),
                certificate: approved.certificate.clone(),
            },
            next: None,
        })
    }

    pub(super) fn has_key_of(&self, other: &Self) -> bool {
        self.current.key.expose() == other.current.key.expose()
    }

    fn parse(path: &Path, content: &[u8]) -> Result<Self, IdentityError> {
        let invalid = |error: serde_json::Error| IdentityError::Parse {
            path: path.to_owned(),
            line: error.line(),
            column: error.column(),
        };
        let Versioned { version } = serde_json::from_slice(content).map_err(invalid)?;
        if version != VERSION {
            return Err(IdentityError::Version {
                path: path.to_owned(),
                version,
            });
        }
        let identity: Self = serde_json::from_slice(content).map_err(invalid)?;
        let counts = 0..=LARGEST;
        let proof = identity.proof.as_ref().map_or("", Hidden::expose);
        if !counts.contains(&identity.term)
            || !counts.contains(&identity.session)
            || proof.chars().count() > PROOF_LIMIT
        {
            return Err(IdentityError::Bounds);
        }
        Ok(identity)
    }

    pub(super) fn check(&self, node: &Node) -> Result<(), IdentityError> {
        let trusted: Fingerprint = node.ca.parse()?;
        let root = Fingerprint::of_certificate(&self.root)?;
        if root != trusted {
            return Err(IdentityError::Root { trusted, root });
        }
        if node.instance != Some(self.instance) {
            return Err(IdentityError::Number("installation"));
        }
        if node.node != Some(self.node) {
            return Err(IdentityError::Number("node"));
        }
        Ok(())
    }

    pub(super) fn credentials(&self) -> Result<Credentials, TlsError> {
        let key = NodeKey::from_pem(self.current.key.expose())?;
        let current = NodeTls::new(&tls::Identity {
            instance: self.instance.to_string(),
            node: self.node.to_string(),
            root: self.root.clone(),
            certificate: self.current.certificate.expose().to_owned(),
            key: NodeKey::from_pem(self.current.key.expose())?,
        })?
        .renewed(&key, self.current.certificate.expose())?;
        let next = match &self.next {
            None => None,
            Some(next) => {
                let key = NodeKey::from_pem(next.key.expose())?;
                Some(match &next.certificate {
                    Some(certificate) => Next::Ready(current.renewed(&key, certificate.expose())?),
                    None => Next::Key(Box::new(key)),
                })
            }
        };
        Ok(Credentials { current, next })
    }

    pub(super) fn has_successor(&self) -> bool {
        let next = self.next.as_ref();
        next.is_some_and(|next| next.certificate.is_some())
    }

    fn counts_on_from(&self, former: &Self) -> bool {
        let root = |identity: &Self| Fingerprint::of_certificate(&identity.root).ok();
        self.node == former.node
            && (self.root == former.root || root(self).is_some_and(|own| root(former) == Some(own)))
    }
}

pub(super) struct Keeper {
    dir: PathBuf,
    kept: Option<Identity>,
    content: Option<Vec<u8>>,
}

impl Keeper {
    pub(super) fn open(dir: &Path) -> Result<Self, IdentityError> {
        let path = dir.join(FILE);
        let content = read(dir, &path)?;
        let kept = match &content {
            Some(content) => Some(Identity::parse(&path, content)?),
            None => None,
        };
        Ok(Self {
            dir: dir.to_owned(),
            kept,
            content,
        })
    }

    pub(super) fn identity(&self) -> Option<&Identity> {
        self.kept.as_ref()
    }

    pub(super) fn replace(&mut self, identity: Identity) -> io::Result<()> {
        let _turn = turn(&self.dir)?;
        self.put(identity)
    }

    fn put(&mut self, mut identity: Identity) -> io::Result<()> {
        if let Some(former) = &self.kept
            && !identity.counts_on_from(former)
        {
            identity.session = 0;
            identity.proof = None;
        }
        let content = serde_json::to_vec(&identity)?;
        if let Err(error) = place(&self.dir, FILE, &content, Lasting::Synced) {
            if let Ok(present) = read(&self.dir, &self.dir.join(FILE)) {
                self.content = present;
            }
            return Err(error);
        }
        self.kept = Some(identity);
        self.content = Some(content);
        Ok(())
    }

    pub(super) fn change(&mut self, change: Change) -> io::Result<()> {
        let Some(mut identity) = self.kept.clone() else {
            return Err(io::Error::other("there is no identity to change"));
        };
        let _turn = turn(&self.dir)?;
        let present = read(&self.dir, &self.dir.join(FILE)).map_err(io::Error::other)?;
        if present != self.content {
            return Err(io::Error::other(
                "the identity of this node was replaced after this service had read it; the service has to start again",
            ));
        }
        match change {
            Change::Session { number, proof } => {
                identity.session = number;
                identity.proof = Some(proof);
            }
            Change::Term(term) => identity.term = term,
            Change::Renewing(key) => {
                identity.next = Some(Successor {
                    key,
                    certificate: None,
                });
            }
            Change::Renewed(certificate) => match &mut identity.next {
                Some(next) => next.certificate = Some(certificate),
                None => return Err(io::Error::other("there is no key for the new certificate")),
            },
            Change::Switched => match identity.next.take() {
                None => return Ok(()),
                Some(Successor {
                    key,
                    certificate: Some(certificate),
                }) => identity.current = Current { key, certificate },
                Some(_) => return Err(io::Error::other("the new key has no certificate yet")),
            },
            Change::Reverted => {
                if identity.next.take().is_none() {
                    return Ok(());
                }
            }
        }
        self.put(identity)
    }
}

fn turn(dir: &Path) -> io::Result<Flock<File>> {
    Flock::lock(File::open(dir)?, FlockArg::LockExclusive).map_err(|(_, error)| error.into())
}

pub(super) fn read(dir: &Path, path: &Path) -> Result<Option<Vec<u8>>, IdentityError> {
    let failed = |source| IdentityError::Read {
        path: path.to_owned(),
        source,
    };
    let exposed = || IdentityError::Exposed {
        path: path.to_owned(),
    };
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path);
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let meta = file.metadata().map_err(failed)?;
    let owner = fs::metadata(dir).map_err(failed)?.uid();
    if !meta.is_file() || meta.uid() != owner || meta.mode() & OTHERS != 0 {
        return Err(exposed());
    }
    let mut content = Vec::new();
    let read = file.take(LIMIT + 1).read_to_end(&mut content);
    if read.map_err(failed)? as u64 > LIMIT {
        return Err(failed(io::ErrorKind::FileTooLarge.into()));
    }
    Ok(Some(content))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lasting {
    Synced,
    Loose,
}

pub(super) fn place(dir: &Path, name: &str, content: &[u8], lasting: Lasting) -> io::Result<()> {
    let fresh = dir.join(format!("{name}.new"));
    match fs::remove_file(&fresh) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(MODE)
        .open(&fresh)?;
    let home = File::open(dir)?;
    let owner = home.metadata()?;
    if owner.uid() != geteuid().as_raw() {
        fchown(&file, Some(owner.uid()), Some(owner.gid()))?;
    }
    file.write_all(content)?;
    if lasting == Lasting::Synced {
        file.sync_all()?;
    }
    fs::rename(&fresh, dir.join(name))?;
    if lasting == Lasting::Synced {
        home.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::SystemTime;

    use keel_link::pki::Authority;
    use serde_json::{Value, json};

    use super::*;

    pub(in crate::agent) const INSTANCE: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T8";
    pub(in crate::agent) const NODE: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVW";

    pub(in crate::agent) fn issued(authority: &Authority) -> (String, String) {
        let key = NodeKey::generate().unwrap();
        let now = SystemTime::now();
        let issued = authority.node(NODE, key.public_key(), now).unwrap();
        (key.pem(), issued.certificate)
    }

    pub(in crate::agent) fn identity(authority: &Authority) -> Identity {
        let (key, certificate) = issued(authority);
        Identity {
            version: VERSION,
            instance: INSTANCE.parse().unwrap(),
            node: NODE.parse().unwrap(),
            term: 3,
            session: 7,
            proof: Some(Hidden::new("3.proof")),
            root: authority.certificate_pem().to_owned(),
            current: Current {
                key: Hidden::new(key),
                certificate: Hidden::new(certificate),
            },
            next: None,
        }
    }

    pub(in crate::agent) fn authority() -> Authority {
        Authority::create(INSTANCE, SystemTime::now()).unwrap()
    }

    pub(in crate::agent) fn on_disk(dir: &Path) -> Value {
        serde_json::from_slice(&fs::read(dir.join(FILE)).unwrap()).unwrap()
    }

    pub(in crate::agent) fn node(authority: &Authority) -> Node {
        Node {
            version: 1,
            panel: "panel.example.net:1501".to_owned(),
            ca: format!("sha256:{}", authority.fingerprint()),
            instance: Some(INSTANCE.parse().unwrap()),
            node: Some(NODE.parse().unwrap()),
            release_key: None,
        }
    }

    #[test]
    fn every_change_is_on_the_disk_and_a_repeated_one_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let authority = authority();
        let mut keeper = Keeper::open(dir.path()).unwrap();
        assert!(keeper.identity().is_none());
        assert!(keeper.change(Change::Term(4)).is_err());
        fs::write(dir.path().join("identity.json.new"), "left behind").unwrap();
        keeper.replace(identity(&authority)).unwrap();
        let meta = fs::metadata(dir.path().join(FILE)).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o600);
        let first = on_disk(dir.path());
        assert_eq!(first["node"], NODE);
        assert_eq!(first["next"], Value::Null);

        let proof = Hidden::new("4.next");
        keeper.change(Change::Term(4)).unwrap();
        keeper.change(Change::Session { number: 8, proof }).unwrap();
        let (key, certificate) = issued(&authority);
        assert!(keeper.change(Change::Renewed(Hidden::new("c"))).is_err());
        keeper
            .change(Change::Renewing(Hidden::new(key.clone())))
            .unwrap();
        assert_eq!(
            on_disk(dir.path())["next"],
            json!({ "key": key, "certificate": null })
        );
        assert!(keeper.change(Change::Switched).is_err());
        assert!(!keeper.identity().unwrap().has_successor());
        keeper
            .change(Change::Renewed(Hidden::new(certificate.clone())))
            .unwrap();
        let mut again = Keeper::open(dir.path()).unwrap();
        assert!(again.identity().unwrap().has_successor());
        let credentials = again.identity().unwrap().credentials().unwrap();
        assert!(matches!(credentials.next, Some(Next::Ready(_))));
        let renewed = fs::read(dir.path().join(FILE)).unwrap();
        again.change(Change::Reverted).unwrap();
        again.change(Change::Reverted).unwrap();
        assert_eq!(on_disk(dir.path())["current"], first["current"]);
        let refused = keeper.change(Change::Term(9)).unwrap_err().to_string();
        assert!(refused.contains("was replaced"), "{refused}");
        assert_eq!(on_disk(dir.path())["term"], 4);
        fs::write(dir.path().join(FILE), renewed).unwrap();

        for _ in 0..2 {
            keeper.change(Change::Switched).unwrap();
            let kept = on_disk(dir.path());
            assert_eq!(
                kept["current"],
                json!({ "key": key, "certificate": certificate })
            );
            assert_eq!(
                (
                    &kept["next"],
                    &kept["term"],
                    &kept["session"],
                    &kept["proof"]
                ),
                (&Value::Null, &json!(4), &json!(8), &json!("4.next"))
            );
        }
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [FILE]);
    }

    #[test]
    fn the_number_and_its_proof_do_not_outlive_the_authority_or_the_node_they_belong_to() {
        let (ours, other) = (authority(), authority());
        let same = identity(&ours);
        let mut renamed = identity(&ours);
        renamed.node = Id::generate();
        for (next, number) in [(same, 7), (identity(&other), 0), (renamed, 0)] {
            let dir = tempfile::tempdir().unwrap();
            let mut keeper = Keeper::open(dir.path()).unwrap();
            keeper.replace(identity(&ours)).unwrap();
            keeper.replace(next).unwrap();
            let kept = on_disk(dir.path());
            assert_eq!(kept["session"], number);
            assert_eq!(kept["proof"].is_null(), number == 0);
        }
    }

    #[test]
    fn an_identity_others_could_read_or_that_is_not_understood_is_refused_without_its_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let good = serde_json::to_value(identity(&authority())).unwrap();
        let changed = |field: &str, value: Value| {
            let mut identity = good.clone();
            identity[field] = value;
            identity.to_string()
        };
        let put = |text: &str, mode: u32| {
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
            Keeper::open(dir.path())
        };
        assert!(put(&changed("later", json!(1)), 0o600).is_ok());
        for mode in [0o640, 0o604] {
            let refused = put(&good.to_string(), mode).err();
            assert!(matches!(refused, Some(IdentityError::Exposed { .. })));
        }
        for text in [
            String::new(),
            "{}".to_owned(),
            changed("version", json!(2)),
            changed("node", json!(NODE.to_lowercase())),
            changed("term", json!("secret")),
            changed("current", json!("secret")),
            changed("session", json!(-1)),
            changed("session", json!(1_i64 << 53)),
            changed("proof", json!("secret".repeat(100))),
        ] {
            let refused = put(&text, 0o600).err().unwrap();
            let told = format!("{refused} {refused:?}");
            assert!(!told.contains("secret"), "{told}");
        }
        fs::rename(&path, dir.path().join("elsewhere")).unwrap();
        symlink(dir.path().join("elsewhere"), &path).unwrap();
        assert!(Keeper::open(dir.path()).is_err());
        let shown = format!("{:?}", identity(&authority()));
        assert!(!shown.contains("PRIVATE") && !shown.contains("3.proof"));
    }

    #[test]
    fn an_identity_serves_only_the_node_its_file_describes() {
        let (ours, other) = (authority(), authority());
        let identity = identity(&ours);
        let right = node(&ours);
        identity.check(&right).unwrap();
        let another = Some(Id::generate());
        for wrong in [
            node(&other),
            Node {
                ca: "sha256:00".to_owned(),
                ..right.clone()
            },
            Node {
                instance: another,
                ..right.clone()
            },
            Node {
                node: another,
                ..right.clone()
            },
            Node {
                node: None,
                ..right
            },
        ] {
            assert!(identity.check(&wrong).is_err(), "{wrong:?}");
        }
        let mut foreign = identity.clone();
        let (key, certificate) = issued(&other);
        foreign.current = Current {
            key: Hidden::new(key),
            certificate: Hidden::new(certificate),
        };
        assert!(foreign.credentials().is_err());
        let mut mixed = identity;
        mixed.current.key = Hidden::new(issued(&ours).0);
        assert!(mixed.credentials().is_err());
    }
}
