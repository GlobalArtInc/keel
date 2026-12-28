use std::cmp::Ordering;
use std::collections::HashSet;
use std::net::IpAddr;

use keel_link::message::{Apply, Approved, EnrolRefusal, Hidden, Kept};
use keel_link::pki::{Fingerprint, PublicKey};
use keel_sdk::chrono::{DateTime, TimeDelta, Utc};
use keel_sdk::schemars::JsonSchema;
use keel_sdk::sea_orm::sea_query::{LockType, Query};
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, IntoActiveModel,
    QueryFilter, QueryOrder, QuerySelect, Select, Set, Statement,
};
use keel_sdk::serde::{Deserialize, Serialize};
use keel_sdk::types::ErrorCode;
use keel_sdk::{Db, Id, KeelError, Result, Secret, serde_json};
use rand::TryRng;
use rand::rngs::SysRng;

use super::api::ERROR_STORED;
use super::authority::{Authorities, ERROR_AUTHORITY};
use super::entity::{admission, certificate, node};
use super::nodes::{self, affected, execute, held, parsed};
use super::{restore, transaction};
use crate::auth::api::token_hash;

pub const KEY_PREFIX: &str = "NODE-";
pub const KEY_SYMBOLS: usize = 16;
pub const TTL: TimeDelta = TimeDelta::minutes(30);
pub const SKEW: TimeDelta = TimeDelta::seconds(60);
pub const ERROR_ENTROPY: &str = "cluster.error.entropy";
pub const ERROR_REQUEST: &str = "cluster.node.error.request";
pub const ERROR_FINGERPRINT: &str = "cluster.node.error.fingerprint";

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const GROUP: usize = 4;
const TEXT: usize = 128;

const OPEN: &str = "INSERT INTO cluster_admission \
    (id, node_id, key_hash, products, keep, expires_at, created_at, created_by) \
    VALUES ($1, $2, $3, $4, false, $5, $6, $7)";
const PENDING: &str = "UPDATE cluster_node SET state = 'pending' \
    WHERE id = $1 AND state = 'invited'";
const INVITED: &str = "UPDATE cluster_node SET state = 'invited' \
    WHERE id = $1 AND state = 'pending'";
const INVITED_ALL: &str = "UPDATE cluster_node SET state = 'invited' WHERE state = 'pending'";
const DECIDE: &str = "UPDATE cluster_admission SET decided_at = $2, decided_by = $3 \
    WHERE id = $1 AND decided_at IS NULL";
const CLOSE: &str = "UPDATE cluster_admission SET decided_at = $2, decided_by = $3, \
    expires_at = LEAST(expires_at, $2) WHERE node_id = $1 AND decided_at IS NULL";
const CLOSE_ALL: &str = "UPDATE cluster_admission SET decided_at = $1, decided_by = $2, \
    expires_at = LEAST(expires_at, $1) WHERE decided_at IS NULL";
const ISSUED: &str = "SELECT held.certificate, authority.certificate AS root \
    FROM cluster_certificate held JOIN cluster_authority authority ON authority.id = held.authority_id \
    JOIN cluster_node node ON node.id = held.node_id AND node.removed_at IS NULL \
    WHERE held.fingerprint = $1 AND held.node_id = $2 AND held.ended_as IS NULL \
    AND held.not_after > $3 AND authority.state = 'current'";

pub struct Invitation {
    pub key: Secret,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug)]
pub enum Verdict {
    Waiting,
    Approved(Approved),
    Refused(EnrolRefusal),
}

#[derive(Debug)]
pub struct Applied {
    pub admission: Option<Id>,
    pub changed: bool,
    pub verdict: Verdict,
}

impl Applied {
    fn refused(reason: EnrolRefusal) -> Self {
        Self {
            admission: None,
            changed: false,
            verdict: Verdict::Refused(reason),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "ClusterNodeServer")]
pub struct Server {
    pub name: String,
    pub os: String,
    pub version: String,
    pub arch: String,
    pub boot: String,
}

impl Server {
    fn of(asked: &Apply) -> Self {
        Self {
            name: legible(&asked.name),
            os: legible(&asked.os),
            version: legible(&asked.version),
            arch: legible(&asked.arch),
            boot: legible(&asked.boot),
        }
    }
}

pub async fn composition(tx: &Db, id: &Id) -> Result<Option<Vec<String>>> {
    held(tx, id).await?;
    Ok(admission::Entity::find()
        .filter(admission::Column::NodeId.eq(id.to_string()))
        .order_by_desc(admission::Column::CreatedAt)
        .order_by_desc(admission::Column::Id)
        .one(tx)
        .await?
        .map(|former| former.products)
        .filter(|products| !products.is_empty()))
}

pub async fn open(
    tx: &Db,
    id: &Id,
    products: &[String],
    by: &Id,
    now: DateTime<Utc>,
) -> Result<Invitation> {
    held(tx, id).await?;
    close(tx, id, by, now).await?;
    let key = generate()?;
    let expires_at = now + TTL;
    execute(
        tx,
        OPEN,
        [
            Id::generate().to_string().into(),
            id.to_string().into(),
            hash(key.expose()).into(),
            products.to_vec().into(),
            expires_at.into(),
            now.into(),
            by.to_string().into(),
        ],
    )
    .await?;
    Ok(Invitation { key, expires_at })
}

pub async fn apply(
    tx: &Db,
    instance: &Id,
    asked: &Apply,
    from: IpAddr,
    now: DateTime<Utc>,
) -> Result<Applied> {
    transaction(tx)?;
    let Some(known) = admission::Entity::find()
        .filter(admission::Column::KeyHash.eq(hash(asked.key.expose())))
        .one(tx)
        .await?
    else {
        return Ok(Applied::refused(EnrolRefusal::Key));
    };
    if restore::replaced_by(tx, LockType::Share).await?.is_some() {
        return Ok(Applied::refused(EnrolRefusal::Rejected));
    }
    let node = parsed(&known.node_id)?;
    match held(tx, &node).await {
        Err(gone) if gone.code() == ErrorCode::NotFound => {
            return Ok(Applied::refused(EnrolRefusal::Rejected));
        }
        other => other?,
    };
    let row = admission::Entity::find_by_id(&known.id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::internal(ERROR_STORED).param("value", known.id))?;
    let fingerprint = asked.public_key.fingerprint().to_string();
    if row
        .fingerprint
        .as_ref()
        .is_some_and(|bound| *bound != fingerprint)
    {
        return Ok(Applied::refused(EnrolRefusal::Used));
    }
    let admission = Some(parsed(&row.id)?);
    let verdict = match verdict(tx, instance, &row, now).await? {
        Verdict::Waiting => match refusal(instance, &row, asked, now) {
            Some(reason) => return Ok(Applied::refused(reason)),
            None => Verdict::Waiting,
        },
        settled => settled,
    };
    let changed = matches!(verdict, Verdict::Waiting) && row.fingerprint.is_none();
    if changed {
        let mut bound = row.into_active_model();
        bound.public_key = Set(Some(asked.public_key.to_string()));
        bound.fingerprint = Set(Some(fingerprint));
        bound.facts_json = Set(Some(serde_json::to_value(Server::of(asked))?));
        bound.addr = Set(Some(from.to_canonical().to_string()));
        bound.keep = Set(asked.keep.is_some());
        bound.update(tx).await?;
        execute(tx, PENDING, [node.to_string().into()]).await?;
    }
    Ok(Applied {
        admission,
        changed,
        verdict,
    })
}

pub async fn standing(
    db: &Db,
    instance: &Id,
    admission: &Id,
    now: DateTime<Utc>,
) -> Result<Verdict> {
    if restore::is_replaced(db).await? {
        return Ok(Verdict::Refused(EnrolRefusal::Rejected));
    }
    let present = Query::select()
        .column(node::Column::Id)
        .from(node::Entity)
        .and_where(node::Column::RemovedAt.is_null())
        .to_owned();
    match admission::Entity::find_by_id(admission.to_string())
        .filter(admission::Column::NodeId.in_subquery(present))
        .one(db)
        .await?
    {
        Some(row) => verdict(db, instance, &row, now).await,
        None => Ok(Verdict::Refused(EnrolRefusal::Rejected)),
    }
}

pub async fn approve(
    tx: &Db,
    authorities: &Authorities,
    id: &Id,
    seen: &str,
    by: &Id,
    now: DateTime<Utc>,
) -> Result<certificate::Model> {
    transaction(tx)?;
    restore::managing(tx, LockType::Share).await?;
    authorities
        .current(tx, now)
        .await?
        .ok_or_else(|| KeelError::conflict(ERROR_AUTHORITY))?;
    held(tx, id).await?;
    let row = living(id, now)
        .filter(admission::Column::PublicKey.is_not_null())
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::conflict(ERROR_REQUEST))?;
    let key: PublicKey = row
        .public_key
        .as_deref()
        .and_then(|key| key.parse().ok())
        .ok_or_else(|| KeelError::internal(ERROR_STORED).param("value", row.id.as_str()))?;
    if seen.parse::<Fingerprint>().ok() != Some(key.fingerprint()) {
        return Err(KeelError::conflict(ERROR_FINGERPRINT));
    }
    let decided = affected(
        tx,
        DECIDE,
        [row.id.into(), now.into(), by.to_string().into()],
    )
    .await?;
    if decided != 1 {
        return Err(KeelError::conflict(ERROR_REQUEST));
    }
    close(tx, id, by, now).await?;
    nodes::approve(tx, authorities, id, &key, by, now).await
}

pub async fn reject(tx: &Db, id: &Id, by: &Id, now: DateTime<Utc>) -> Result<()> {
    held(tx, id).await?;
    living(id, now)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::conflict(ERROR_REQUEST))?;
    close(tx, id, by, now).await
}

pub async fn close(tx: &Db, id: &Id, by: &Id, now: DateTime<Utc>) -> Result<()> {
    transaction(tx)?;
    execute(tx, INVITED, [id.to_string().into()]).await?;
    execute(
        tx,
        CLOSE,
        [id.to_string().into(), now.into(), by.to_string().into()],
    )
    .await
}

pub async fn close_all(tx: &Db, by: &Id, now: DateTime<Utc>) -> Result<()> {
    transaction(tx)?;
    execute(tx, INVITED_ALL, []).await?;
    execute(tx, CLOSE_ALL, [now.into(), by.to_string().into()]).await
}

pub(super) async fn latest(
    db: &Db,
    id: &Id,
    now: DateTime<Utc>,
) -> Result<Option<admission::Model>> {
    Ok(living(id, now).one(db).await?)
}

pub(super) async fn waiting(db: &Db, now: DateTime<Utc>) -> Result<HashSet<String>> {
    Ok(admission::Entity::find()
        .select_only()
        .column(admission::Column::NodeId)
        .filter(admission::Column::DecidedAt.is_null())
        .filter(admission::Column::ExpiresAt.gt(now))
        .filter(admission::Column::PublicKey.is_not_null())
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect())
}

fn living(id: &Id, now: DateTime<Utc>) -> Select<admission::Entity> {
    admission::Entity::find()
        .filter(admission::Column::NodeId.eq(id.to_string()))
        .filter(admission::Column::DecidedAt.is_null())
        .filter(admission::Column::ExpiresAt.gt(now))
        .order_by_desc(admission::Column::CreatedAt)
        .order_by_desc(admission::Column::Id)
}

async fn verdict(
    db: &Db,
    instance: &Id,
    row: &admission::Model,
    now: DateTime<Utc>,
) -> Result<Verdict> {
    match row.decided_at {
        None if row.expires_at > now => Ok(Verdict::Waiting),
        None => Ok(Verdict::Refused(EnrolRefusal::Expired)),
        Some(at) => match row.expires_at.cmp(&at) {
            Ordering::Greater => issued(db, instance, row, now).await,
            Ordering::Equal => Ok(Verdict::Refused(EnrolRefusal::Rejected)),
            Ordering::Less => Ok(Verdict::Refused(EnrolRefusal::Expired)),
        },
    }
}

async fn issued(
    db: &Db,
    instance: &Id,
    row: &admission::Model,
    now: DateTime<Utc>,
) -> Result<Verdict> {
    let found = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            ISSUED,
            [
                row.fingerprint.clone().into(),
                row.node_id.clone().into(),
                now.into(),
            ],
        ))
        .await?;
    Ok(match found {
        Some(found) => Verdict::Approved(Approved {
            node: row.node_id.clone(),
            instance: instance.to_string(),
            certificate: Hidden::new(found.try_get::<String>("", "certificate")?),
            authority: Hidden::new(found.try_get::<String>("", "root")?),
        }),
        None => Verdict::Refused(EnrolRefusal::Rejected),
    })
}

fn refusal(
    instance: &Id,
    row: &admission::Model,
    asked: &Apply,
    now: DateTime<Utc>,
) -> Option<EnrolRefusal> {
    match &asked.keep {
        Some(Kept { instance: kept, .. }) if *kept != instance.to_string() => {
            return Some(EnrolRefusal::Instance);
        }
        Some(Kept { node, .. }) if *node != row.node_id => return Some(EnrolRefusal::Node),
        _ => {}
    }
    let apart = now.timestamp_millis().abs_diff(asked.time);
    (apart > SKEW.num_milliseconds().unsigned_abs()).then_some(EnrolRefusal::Clock)
}

fn legible(text: &str) -> String {
    text.chars()
        .take(TEXT)
        .map(|symbol| match symbol {
            ' '..='~' => symbol,
            _ => '?',
        })
        .collect()
}

fn generate() -> Result<Secret> {
    let mut bytes = [0u8; KEY_SYMBOLS];
    SysRng.try_fill_bytes(&mut bytes).map_err(|error| {
        KeelError::internal(ERROR_ENTROPY).source(std::io::Error::other(error.to_string()))
    })?;
    let groups: Vec<String> = bytes
        .chunks(GROUP)
        .map(|group| {
            group
                .iter()
                .map(|byte| char::from(ALPHABET[usize::from(byte % 32)]))
                .collect()
        })
        .collect();
    Ok(Secret::new(format!("{KEY_PREFIX}{}", groups.join("-"))))
}

pub(super) fn hash(key: &str) -> String {
    token_hash(&key.trim().to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_node_and_four_groups_of_four_unambiguous_symbols_hashed_without_case() {
        let key = generate().expect("entropy");
        let text = key.expose();
        let groups: Vec<&str> = text
            .strip_prefix(KEY_PREFIX)
            .expect("the prefix")
            .split('-')
            .collect();
        assert_eq!(groups.len() * GROUP, KEY_SYMBOLS);
        for group in groups {
            assert_eq!(group.len(), GROUP, "{text}");
            assert!(group.bytes().all(|symbol| ALPHABET.contains(&symbol)));
        }
        assert!(!b"ILOU".iter().any(|symbol| ALPHABET.contains(symbol)));
        assert_ne!(generate().expect("entropy").expose(), text);
        assert_eq!(
            hash(text),
            hash(&format!("  {}\n", text.to_ascii_lowercase()))
        );
        assert_eq!(hash(text).len(), 64);
    }

    #[test]
    fn what_a_server_says_of_itself_is_shown_short_and_without_control_or_foreign_symbols() {
        assert_eq!(
            legible("Debian GNU/Linux 13 (trixie)"),
            "Debian GNU/Linux 13 (trixie)"
        );
        assert_eq!(legible("a\0b\n\u{1b}[2J\u{202e}c"), "a?b??[2J?c");
        assert_eq!(legible(&"é".repeat(9000)), "?".repeat(TEXT));
    }
}
