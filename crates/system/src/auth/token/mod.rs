pub mod functions;

use std::net::IpAddr;

use ipnet::IpNet;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::{Expr, SimpleExpr};
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, Select, Set,
};
use keel_sdk::types::Level;
use keel_sdk::{Db, Id, KeelError, Principal, Result, Secret};

use super::entity::token::{self, StoredAssistant, StoredNets, StoredScope, TokenScope};
use super::password::{hex, random_bytes};
use super::{retire, session, standing};

pub const API_TOKEN_PREFIX: &str = "kat_";
pub const PEER_TOKEN_PREFIX: &str = "kpt_";
pub const ASSISTANT_TOKEN_PREFIX: &str = "kmt_";
pub const TOKEN_LEN: usize = 32;
const ERROR_IP_WIDER: &str = "auth.error.token_ip_wider";
const ERROR_EXPIRES_WIDER: &str = "auth.error.token_expires_wider";

pub struct Issue<'a> {
    pub principal: &'a Principal,
    pub name: &'a str,
    pub level: Level,
    pub scope: TokenScope,
    pub ip_allow: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub link: Option<Id>,
    pub method: Option<String>,
    pub signed_in: Option<String>,
    pub assistant: Option<StoredAssistant>,
    pub parent: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    Program,
    Assistant,
}

impl Holder {
    fn holds(self) -> SimpleExpr {
        match self {
            Holder::Program => token::Column::Assistant.is_null(),
            Holder::Assistant => token::Column::Assistant.is_not_null(),
        }
    }
}

pub fn generate() -> Result<Secret> {
    Ok(Secret::new(format!(
        "{API_TOKEN_PREFIX}{}",
        hex(&random_bytes(TOKEN_LEN)?)
    )))
}

pub fn generate_peer() -> Result<Secret> {
    Ok(Secret::new(format!(
        "{PEER_TOKEN_PREFIX}{}",
        hex(&random_bytes(TOKEN_LEN)?)
    )))
}

pub fn generate_assistant() -> Result<Secret> {
    Ok(Secret::new(format!(
        "{ASSISTANT_TOKEN_PREFIX}{}",
        hex(&random_bytes(TOKEN_LEN)?)
    )))
}

pub fn is_token(value: &str) -> bool {
    value.starts_with(API_TOKEN_PREFIX)
}

pub fn is_assistant_token(value: &str) -> bool {
    value.starts_with(ASSISTANT_TOKEN_PREFIX)
}

pub fn is_peer_token(value: &str) -> bool {
    value.strip_prefix(PEER_TOKEN_PREFIX).is_some_and(|rest| {
        rest.len() == TOKEN_LEN * 2 && rest.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

pub fn hash(token: &str) -> String {
    session::hash(token)
}

pub async fn issue(db: &Db, issue: Issue<'_>, now: DateTime<Utc>) -> Result<(Id, Secret)> {
    let id = Id::generate();
    let token = match issue.assistant {
        Some(_) => generate_assistant()?,
        None => generate()?,
    };
    token::ActiveModel {
        id: Set(id.to_string()),
        token_hash: Set(hash(token.expose())),
        principal_id: Set(issue.principal.id.to_string()),
        account_id: Set(issue.principal.account_id.to_string()),
        name: Set(issue.name.to_owned()),
        level: Set(issue.level.as_str().to_owned()),
        scope: Set(StoredScope(issue.scope)),
        ip_allow: Set(StoredNets(issue.ip_allow)),
        expires_at: Set(issue.expires_at),
        last_used_at: Set(None),
        created_at: Set(now),
        revoked_at: Set(None),
        link_principal_id: Set(issue.link.map(|link| link.to_string())),
        method: Set(issue.method),
        signed_in_id: Set(issue.signed_in),
        assistant: Set(issue.assistant),
        parent_token_id: Set(issue.parent),
    }
    .insert(db)
    .await?;
    Ok((id, token))
}

pub fn nets_within(asked: Option<&[String]>, parent: Option<&token::Model>) -> Result<Vec<String>> {
    let held = parent.map_or(&[][..], |row| row.ip_allow.0.as_slice());
    let Some(asked) = asked else {
        return Ok(held.to_vec());
    };
    if held.is_empty() {
        return Ok(asked.to_vec());
    }
    let wider = |field: String| {
        KeelError::validation(ERROR_IP_WIDER)
            .field(field)
            .param("allowed", held.join(", "))
    };
    if asked.is_empty() {
        return Err(wider("ipAllow".to_owned()));
    }
    let nets = held
        .iter()
        .map(|net| parse_net(net))
        .collect::<Result<Vec<_>>>()?;
    for (index, net) in asked.iter().enumerate() {
        let wanted = parse_net(net)?;
        if !nets.iter().any(|net| net.contains(&wanted)) {
            return Err(wider(format!("ipAllow[{index}]")));
        }
    }
    Ok(asked.to_vec())
}

pub fn expiry_within(
    asked: Option<DateTime<Utc>>,
    parent: Option<&token::Model>,
) -> Result<Option<DateTime<Utc>>> {
    match (asked, parent.and_then(|row| row.expires_at)) {
        (Some(asked), Some(until)) if asked.timestamp_micros() > until.timestamp_micros() => {
            Err(KeelError::validation(ERROR_EXPIRES_WIDER)
                .field("expiresAt")
                .param("until", until.to_rfc3339()))
        }
        (asked, until) => Ok(asked.or(until)),
    }
}

fn live(which: SimpleExpr, now: DateTime<Utc>) -> Select<token::Entity> {
    token::Entity::find()
        .filter(which)
        .filter(token::Column::RevokedAt.is_null())
        .filter(
            Condition::any()
                .add(token::Column::ExpiresAt.is_null())
                .add(token::Column::ExpiresAt.gt(now)),
        )
}

pub async fn resolve(
    db: &Db,
    token_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<token::Model>> {
    Ok(live(token::Column::TokenHash.eq(token_hash), now)
        .one(db)
        .await?)
}

pub async fn hold(db: &Db, id: &str, now: DateTime<Utc>) -> Result<Option<token::Model>> {
    Ok(live(token::Column::Id.eq(id), now)
        .lock_shared()
        .one(db)
        .await?)
}

pub async fn resolve_standing(
    db: &Db,
    token_hash: &str,
    holder: Holder,
    now: DateTime<Utc>,
) -> Result<Option<token::Model>> {
    Ok(live(token::Column::TokenHash.eq(token_hash), now)
        .filter(holder.holds())
        .filter(standing::token_stands())
        .one(db)
        .await?)
}

pub async fn touch(db: &Db, id: &str, now: DateTime<Utc>) -> Result<()> {
    token::Entity::update_many()
        .col_expr(token::Column::LastUsedAt, Expr::value(now))
        .filter(token::Column::Id.eq(id))
        .exec(db)
        .await?;
    Ok(())
}

pub async fn revoke(db: &Db, id: &str, now: DateTime<Utc>) -> Result<bool> {
    let updated = token::Entity::update_many()
        .col_expr(token::Column::RevokedAt, Expr::value(now))
        .filter(token::Column::Id.eq(id))
        .filter(token::Column::RevokedAt.is_null())
        .exec(db)
        .await?;
    retire::descendants(db, vec![id.to_owned()], now).await?;
    Ok(updated.rows_affected > 0)
}

fn parse_net(net: &str) -> Result<IpNet> {
    net.parse()
        .map_err(|_| KeelError::internal("auth.error.token_net").param("net", net))
}

pub fn allows(nets: &[String], ip: Option<IpAddr>) -> Result<bool> {
    if nets.is_empty() {
        return Ok(true);
    }
    let Some(ip) = ip.map(|ip| ip.to_canonical()) else {
        return Ok(false);
    };
    for net in nets {
        if parse_net(net)?.contains(&ip) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn principal_id(row: &token::Model) -> Result<Id> {
    row.principal_id.parse().map_err(|_| {
        KeelError::internal("auth.error.token_principal")
            .param("id", row.id.as_str())
            .param("principal", row.principal_id.as_str())
    })
}

pub fn ceiling(row: &token::Model) -> Result<Level> {
    row.level.parse().map_err(|_| {
        KeelError::internal("auth.error.token_level_unknown")
            .param("id", row.id.as_str())
            .param("level", row.level.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_the_prefix_and_thirty_two_random_bytes_as_hex_and_only_its_hash_is_kept() {
        let token = generate().expect("entropy");
        let text = token.expose();
        assert!(is_token(text));
        assert!(!session::is_token(text));
        assert_eq!(text.len(), API_TOKEN_PREFIX.len() + TOKEN_LEN * 2);
        assert!(
            text[API_TOKEN_PREFIX.len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        );
        let digest = hash(text);
        assert_eq!(digest.len(), 64);
        assert!(!digest.contains(API_TOKEN_PREFIX));
        assert_ne!(hash(generate().expect("entropy").expose()), digest);
    }

    #[test]
    fn a_peer_token_is_the_fourth_prefix_with_thirty_two_random_bytes_and_no_other_reader_claims_it()
     {
        let token = generate_peer().expect("entropy");
        let text = token.expose();
        assert!(text.starts_with(PEER_TOKEN_PREFIX), "{text}");
        assert_eq!(text.len(), PEER_TOKEN_PREFIX.len() + TOKEN_LEN * 2);
        assert!(is_peer_token(text));
        assert!(!is_token(text));
        assert!(!is_assistant_token(text));
        assert!(!session::is_token(text));
        assert!(!text.starts_with(super::super::LOGIN_KEY_PREFIX));
        assert_ne!(generate_peer().expect("entropy").expose(), text);
        assert_eq!(hash(text).len(), 64);
        for refused in [
            "kpt_",
            "kpt_abc",
            "kat_0000000000000000000000000000000000000000000000000000000000000000",
            "kpt_000000000000000000000000000000000000000000000000000000000000000g",
            "kpt_00000000000000000000000000000000000000000000000000000000000000000",
        ] {
            assert!(!is_peer_token(refused), "{refused}");
        }
        let prefixes = [
            session::TOKEN_PREFIX,
            API_TOKEN_PREFIX,
            PEER_TOKEN_PREFIX,
            ASSISTANT_TOKEN_PREFIX,
            super::super::LOGIN_KEY_PREFIX,
        ];
        for (index, prefix) in prefixes.iter().enumerate() {
            for other in &prefixes[index + 1..] {
                assert!(!prefix.starts_with(other) && !other.starts_with(prefix));
            }
        }
    }

    #[test]
    fn an_api_token_scope_travels_as_the_scope_of_the_principal_and_a_peer_scope_narrows_to_its_masks()
     {
        use keel_sdk::serde_json::{self, json};
        use keel_sdk::types::{AssistantScope, PeerScope, Scope};

        for (token, scope) in [
            (TokenScope::Full, Scope::Full),
            (TokenScope::ReadOnly, Scope::ReadOnly),
            (
                TokenScope::Functions(vec!["svc.*".into()]),
                Scope::Functions(vec!["svc.*".into()]),
            ),
        ] {
            assert_eq!(
                serde_json::to_value(&token).unwrap(),
                serde_json::to_value(&scope).unwrap()
            );
            assert_eq!(TokenScope::of(&scope), token);
            assert_eq!(Scope::from(token), scope);
        }
        let peer = Scope::Peer(PeerScope {
            functions: vec!["svc.*".into()],
            level: Level::Admin,
            on_behalf: true,
        });
        assert_eq!(
            TokenScope::of(&peer),
            TokenScope::Functions(vec!["svc.*".into()])
        );
        let assistant = Scope::Assistant(AssistantScope {
            token: Id::generate(),
            change: true,
            remove: true,
        });
        assert_eq!(
            TokenScope::of(&assistant),
            TokenScope::Functions(Vec::new())
        );
        assert!(
            serde_json::from_value::<TokenScope>(
                json!({ "peer": { "functions": [], "level": "admin" } })
            )
            .is_err()
        );
    }

    #[test]
    fn an_empty_allow_list_admits_every_address_and_a_list_admits_only_its_networks() {
        let local: IpAddr = "127.0.0.1".parse().expect("an address");
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().expect("an address");
        let remote: IpAddr = "10.1.2.3".parse().expect("an address");
        let nets = |list: &[&str]| list.iter().map(|net| (*net).to_owned()).collect::<Vec<_>>();
        assert!(allows(&[], Some(local)).expect("no nets"));
        assert!(allows(&[], None).expect("no nets"));
        assert!(allows(&nets(&["127.0.0.0/8"]), Some(local)).expect("valid nets"));
        assert!(allows(&nets(&["127.0.0.0/8"]), Some(mapped)).expect("valid nets"));
        assert!(!allows(&nets(&["10.0.0.0/8"]), Some(local)).expect("valid nets"));
        assert!(allows(&nets(&["10.0.0.0/8", "127.0.0.1/32"]), Some(local)).expect("valid nets"));
        assert!(allows(&nets(&["10.0.0.0/8"]), Some(remote)).expect("valid nets"));
        assert!(!allows(&nets(&["10.0.0.0/8"]), None).expect("valid nets"));
        let error = allows(&nets(&["not-a-net"]), Some(local)).unwrap_err();
        assert_eq!(error.key(), "auth.error.token_net");
    }
}
