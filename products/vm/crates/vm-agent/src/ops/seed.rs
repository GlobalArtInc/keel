mod guest;
mod iso;

use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;

use super::CLASS;
use crate::errors::{ARGS, NOT_FOUND};
use crate::ledger::Ledger;
use crate::names::SEED_WRITE;
use crate::policy::NodePolicy;
use crate::records::{MachineRecord, Machines};
use crate::spec::InterfaceSpec;
use crate::volumes::Storage;
use crate::{MachineId, Parts};

const ANSWER: Duration = Duration::from_secs(5);
const HOSTNAME_LIMIT: usize = 64;
const LABEL_LIMIT: usize = 63;
const RESOLVERS_LIMIT: usize = 8;
pub const KEYS_LIMIT: usize = 64;
const KEY_LIMIT: usize = 4096;
const USER_DATA_LIMIT: usize = 64 * 1024;
const USER_DATA_HEAD: &str = "#cloud-config";
const SALT_LIMIT: usize = 16;
const DIGEST_LENGTH: usize = 86;
const KEY_KINDS: [&str; 7] = [
    "ssh-ed25519",
    "ssh-rsa",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

type Placed<'a> = (&'a InterfaceSpec, Vec<&'a SeedAddress>);

#[derive(Clone, Default)]
pub struct Ports {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SeedWriteArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub sources: SeedSources,
    pub sealed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SeedSources {
    pub instance: Id,
    #[schemars(length(min = 1, max = HOSTNAME_LIMIT))]
    pub hostname: String,
    pub addresses: Vec<SeedAddress>,
    pub secrets: Option<SeedSecrets>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SeedAddress {
    pub ip: IpAddr,
    pub prefix: u8,
    pub gateway: Option<IpAddr>,
    #[schemars(length(max = RESOLVERS_LIMIT))]
    pub resolvers: Vec<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SeedSecrets {
    #[schemars(length(max = KEYS_LIMIT))]
    pub keys: Vec<Hidden>,
    pub password: Option<SeedPassword>,
    pub user_data: Option<Hidden>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SeedPassword {
    pub hash: Hidden,
    pub ssh: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", transparent)]
#[schemars(crate = "keel::sdk::schemars", transparent)]
pub struct Hidden(String);

impl Hidden {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<String> for Hidden {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Hidden(***)")
    }
}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let parts = parts.clone();
    vec![
        AgentOp::on_object::<SeedWriteArgs, ()>(
            SEED_WRITE,
            |args| args.machine.to_string(),
            move |scope, args| write(&parts, scope, &args),
        )
        .policy(CLASS)
        .answers_within(ANSWER),
    ]
}

pub fn path(policy: &NodePolicy, record: &MachineRecord) -> Result<PathBuf, AgentOpError> {
    let storage = Storage::open(policy, beside(record)?)?;
    Ok(storage.machine(record.id).seed(record.files()).path())
}

pub(super) fn written(
    policy: &NodePolicy,
    record: &MachineRecord,
) -> Result<Option<PathBuf>, AgentOpError> {
    let storage = Storage::open(policy, beside(record)?)?;
    let seed = storage.machine(record.id).seed(record.files());
    Ok(seed.holds()?.then(|| seed.path()))
}

pub(super) fn remove(storage: &Storage, record: &MachineRecord) -> Result<(), AgentOpError> {
    let machine = storage.machine(record.id);
    let mut sets = record.every().into_iter();
    sets.try_for_each(|set| machine.seed(set).remove())
}

fn write(parts: &Parts, scope: &dyn AgentScope, args: &SeedWriteArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, SEED_WRITE, args, || {
        let machine = MachineId::from(args.machine);
        let record = Machines::of(&policy).current(machine, args.epoch)?;
        let image = args.sources.checked(args.sealed, &record.spec.interfaces)?;
        Storage::open(&policy, beside(&record)?)?
            .machine(record.id)
            .seed(record.files())
            .write(&image)
    })
}

pub(super) fn beside(record: &MachineRecord) -> Result<&str, AgentOpError> {
    let disk = record.spec.disks.first().ok_or_else(|| {
        AgentOpError::new(
            NOT_FOUND,
            "the machine has no disk, and its seed and its UEFI variables lie beside the first one",
        )
    })?;
    Ok(&disk.storage)
}

impl SeedSources {
    pub(super) fn checked(
        &self,
        sealed: bool,
        interfaces: &[InterfaceSpec],
    ) -> Result<Vec<u8>, AgentOpError> {
        rule(
            sealed == self.secrets.is_none(),
            "secrets: a sealed seed takes none, and one that is not sealed names them, if only as empty",
        )?;
        self.valid()?;
        self.image(interfaces)
    }

    fn valid(&self) -> Result<(), AgentOpError> {
        rule(
            hostname(&self.hostname),
            "hostname: at most 64 letters, digits, dots and hyphens are expected, in labels of 1 to 63 without a hyphen at either end",
        )?;
        for address in &self.addresses {
            address.valid()?;
        }
        self.secrets.as_ref().map_or(Ok(()), SeedSecrets::valid)
    }

    fn image(&self, interfaces: &[InterfaceSpec]) -> Result<Vec<u8>, AgentOpError> {
        let documents = guest::documents(self, &self.placed(interfaces)?)?;
        Ok(iso::image([
            documents.meta.as_bytes(),
            documents.network.as_bytes(),
            documents.user.as_bytes(),
        ]))
    }

    fn placed<'a>(
        &'a self,
        interfaces: &'a [InterfaceSpec],
    ) -> Result<Vec<Placed<'a>>, AgentOpError> {
        let given = |ip: &IpAddr| self.addresses.iter().find(|given| given.ip == *ip);
        let placed: Option<Vec<_>> = interfaces
            .iter()
            .map(|one| {
                let mut addresses: Vec<_> =
                    one.addresses.iter().map(given).collect::<Option<_>>()?;
                addresses.sort_by_key(|one| one.ip.is_ipv6());
                Some((one, addresses))
            })
            .collect();
        let known: usize = interfaces.iter().map(|one| one.addresses.len()).sum();
        placed
            .filter(|_| self.addresses.len() == known)
            .ok_or_else(|| {
                refused("addresses: each address of the record of the machine is expected once, and no other")
            })
    }
}

impl SeedAddress {
    fn valid(&self) -> Result<(), AgentOpError> {
        let longest = if self.ip.is_ipv6() { 128 } else { 32 };
        rule(
            (1..=longest).contains(&self.prefix),
            "addresses: a prefix of 1 to 32 bits is expected for IPv4 and of 1 to 128 for IPv6",
        )?;
        let gateway = self.gateway.is_none_or(|gateway| {
            gateway.is_ipv6() == self.ip.is_ipv6() && gateway != self.ip && of_a_host(&gateway)
        });
        rule(
            gateway,
            "addresses: a gateway is another host of the same family",
        )?;
        let resolvers = self.resolvers.len() <= RESOLVERS_LIMIT
            && self.resolvers.iter().all(|resolver| {
                let linked = matches!(resolver, IpAddr::V6(ip) if ip.is_unicast_link_local());
                of_a_host(resolver) && !linked
            });
        rule(
            resolvers,
            "addresses: at most 8 resolvers are expected, each the address of a host and none a link-local one of IPv6",
        )
    }

    fn reaches(&self, other: IpAddr) -> bool {
        let prefix = u32::from(self.prefix);
        match (self.ip, other) {
            (IpAddr::V4(own), IpAddr::V4(other)) => {
                (own.to_bits() ^ other.to_bits()).leading_zeros() >= prefix
            }
            (IpAddr::V6(own), IpAddr::V6(other)) => {
                (own.to_bits() ^ other.to_bits()).leading_zeros() >= prefix
            }
            _ => false,
        }
    }
}

impl SeedSecrets {
    fn valid(&self) -> Result<(), AgentOpError> {
        rule(
            self.keys.len() <= KEYS_LIMIT,
            "secrets.keys: at most 64 are expected",
        )?;
        rule(
            self.keys.iter().all(|key| public_key(key.expose())),
            "secrets.keys: public keys of SSH are expected, each on one line of at most 4096 bytes, without options: the kind, the key in base64 and a comment",
        )?;
        rule(
            self.password
                .as_ref()
                .is_none_or(|password| sha512(password.hash.expose())),
            "secrets.password: a hash of the kind $6$ is expected",
        )?;
        rule(
            self.user_data
                .as_ref()
                .is_none_or(|given| user_data(given.expose())),
            "secrets.userData: at most 64 KiB are expected, and the first line is #cloud-config",
        )
    }
}

fn refused(broken: &str) -> AgentOpError {
    AgentOpError::new(ARGS, format!("sources.{broken}"))
}

fn rule(kept: bool, broken: &str) -> Result<(), AgentOpError> {
    if kept { Ok(()) } else { Err(refused(broken)) }
}

pub fn hostname(name: &str) -> bool {
    let label = |label: &str| {
        (1..=LABEL_LIMIT).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    name.len() <= HOSTNAME_LIMIT && name.split('.').all(label)
}

fn of_a_host(address: &IpAddr) -> bool {
    let special = match address {
        IpAddr::V4(address) => address.is_broadcast(),
        IpAddr::V6(address) => address.to_ipv4().is_some(),
    };
    !(special || address.is_unspecified() || address.is_loopback() || address.is_multicast())
}

pub fn public_key(line: &str) -> bool {
    let mut words = line.splitn(3, ' ');
    let (Some(kind), Some(key)) = (words.next(), words.next()) else {
        return false;
    };
    line.len() <= KEY_LIMIT
        && !line.contains(ends_a_line_or_is_no_text)
        && KEY_KINDS.contains(&kind)
        && STANDARD.decode(key).is_ok_and(|key| of_kind(&key, kind))
}

fn of_kind(key: &[u8], kind: &str) -> bool {
    let mut fields = Vec::new();
    let mut rest = key;
    while let Some((length, after)) = rest.split_first_chunk() {
        let field = usize::try_from(u32::from_be_bytes(*length))
            .ok()
            .and_then(|length| after.split_at_checked(length));
        let Some((field, after)) = field else {
            return false;
        };
        fields.push(field);
        rest = after;
    }
    rest.is_empty() && fields.len() > 1 && fields[0] == kind.as_bytes()
}

fn ends_a_line_or_is_no_text(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
        )
}

fn sha512(hash: &str) -> bool {
    let of_the_alphabet = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"./".contains(&byte))
    };
    let Some(rest) = hash.strip_prefix("$6$") else {
        return false;
    };
    let rest = match rest.strip_prefix("rounds=") {
        Some(rest) => match rest.split_once('$') {
            Some((rounds, rest))
                if (4..=9).contains(&rounds.len())
                    && !rounds.starts_with('0')
                    && rounds.bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                rest
            }
            _ => return false,
        },
        None => rest,
    };
    rest.split_once('$').is_some_and(|(salt, digest)| {
        (1..=SALT_LIMIT).contains(&salt.len())
            && digest.len() == DIGEST_LENGTH
            && of_the_alphabet(salt)
            && of_the_alphabet(digest)
    })
}

pub fn user_data(text: &str) -> bool {
    text.len() <= USER_DATA_LIMIT
        && text
            .lines()
            .next()
            .is_some_and(|line| line.trim_end() == USER_DATA_HEAD)
}

#[cfg(all(test, feature = "testing"))]
mod tests;
