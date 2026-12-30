use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::descriptor::Mode;
use crate::envelope::{MetaActor, MetaPrincipal};
use crate::id::Id;
use crate::level::Level;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Principal {
    pub id: Id,
    pub login: String,
    pub level: Level,
    pub account_id: Id,
    pub role: String,
    pub actor: Option<Box<Principal>>,
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<AssistantScope>,
    pub via: Via,
    pub external_id: Option<String>,
    pub origin: Option<String>,
    pub lang: String,
    #[serde(skip)]
    pub grants: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Full,
    Functions(Vec<String>),
    ReadOnly,
    Peer(PeerScope),
    Assistant(AssistantScope),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PeerScope {
    pub functions: Vec<String>,
    pub level: Level,
    #[serde(default)]
    pub on_behalf: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AssistantScope {
    pub token: Id,
    #[serde(default)]
    pub change: bool,
    #[serde(default)]
    pub remove: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AssistantRight {
    Read,
    Change,
    Remove,
}

impl AssistantRight {
    pub fn mode(self) -> Mode {
        match self {
            AssistantRight::Read => Mode::Read,
            AssistantRight::Change | AssistantRight::Remove => Mode::Write,
        }
    }
}

impl AssistantScope {
    pub fn holds(&self, right: AssistantRight) -> bool {
        match right {
            AssistantRight::Read => true,
            AssistantRight::Change => self.change,
            AssistantRight::Remove => self.remove,
        }
    }
}

pub const EXTERNAL_PATTERN: &str = r"^[!#-+\--:<-\[\]-~]+$";
pub const EXTERNAL_MAX_LEN: usize = 256;

const MASK_SUFFIX: &str = ".*";

impl Scope {
    pub fn admits(&self, function: &str) -> bool {
        match self {
            Scope::Full | Scope::ReadOnly => true,
            Scope::Functions(masks) => admitted(masks, function),
            Scope::Peer(peer) => admitted(&peer.functions, function),
            Scope::Assistant(_) => false,
        }
    }

    pub fn admits_write(&self) -> bool {
        match self {
            Scope::Full | Scope::Functions(_) | Scope::Peer(_) => true,
            Scope::ReadOnly => false,
            Scope::Assistant(token) => token.change || token.remove,
        }
    }

    pub fn contains(&self, other: &Scope) -> bool {
        match (self, other) {
            (Scope::Full, _) => true,
            (Scope::Assistant(_), _) | (_, Scope::Assistant(_)) => false,
            (Scope::Functions(_) | Scope::ReadOnly | Scope::Peer(_), Scope::Full) => false,
            (Scope::Functions(outer), Scope::Functions(inner)) => covered(outer, inner),
            (Scope::Functions(outer), Scope::Peer(inner)) => covered(outer, &inner.functions),
            (Scope::Peer(outer), Scope::Functions(inner)) => covered(&outer.functions, inner),
            (Scope::Peer(outer), Scope::Peer(inner)) => {
                covered(&outer.functions, &inner.functions)
                    && inner.level <= outer.level
                    && (outer.on_behalf || !inner.on_behalf)
            }
            (Scope::ReadOnly, Scope::Peer(_)) => false,
            (Scope::Functions(_) | Scope::Peer(_), Scope::ReadOnly) => false,
            (Scope::ReadOnly, Scope::ReadOnly) => true,
            (Scope::ReadOnly, Scope::Functions(_)) => false,
        }
    }
}

fn admitted(masks: &[String], function: &str) -> bool {
    masks.iter().any(|mask| mask_matches(mask, function))
}

fn covered(outer: &[String], inner: &[String]) -> bool {
    inner
        .iter()
        .all(|mask| outer.iter().any(|wider| mask_covers(wider, mask)))
}

pub fn is_mask(text: &str) -> bool {
    let name = text.strip_suffix(MASK_SUFFIX).unwrap_or(text);
    !name.is_empty()
        && name.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
}

fn mask_matches(mask: &str, function: &str) -> bool {
    match mask.strip_suffix(MASK_SUFFIX) {
        Some(prefix) => function
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.') && rest.len() > 1),
        None => mask == function,
    }
}

fn mask_covers(wider: &str, mask: &str) -> bool {
    match (
        wider.strip_suffix(MASK_SUFFIX),
        mask.strip_suffix(MASK_SUFFIX),
    ) {
        (None, None) => wider == mask,
        (None, Some(_)) => false,
        (Some(_), None) => mask_matches(wider, mask),
        (Some(outer), Some(inner)) => outer == inner || mask_matches(wider, inner),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Http,
    Socket,
    Plugin(String),
    Peer(Id),
    Internal,
    Su,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ActorVia {
    Su,
    Socket,
    Peer,
}

#[derive(Debug, thiserror::Error)]
#[error("an actor cannot arrive via {0:?}: only su, socket and peer delegate")]
pub struct NotDelegated(pub Via);

impl TryFrom<&Via> for ActorVia {
    type Error = NotDelegated;

    fn try_from(via: &Via) -> Result<Self, Self::Error> {
        match via {
            Via::Su => Ok(ActorVia::Su),
            Via::Socket => Ok(ActorVia::Socket),
            Via::Peer(_) => Ok(ActorVia::Peer),
            Via::Http | Via::Plugin(_) | Via::Internal => Err(NotDelegated(via.clone())),
        }
    }
}

impl Principal {
    pub fn assistant_token(&self) -> Option<Id> {
        let scoped = match &self.scope {
            Scope::Assistant(scope) => Some(scope.token),
            _ => None,
        };
        self.assistant
            .map(|mark| mark.token)
            .or(scoped)
            .or_else(|| self.actor.as_deref().and_then(Self::assistant_token))
    }

    pub fn is_assistant(&self) -> bool {
        self.assistant_token().is_some()
    }

    pub fn is_narrowed(&self) -> bool {
        self.is_assistant()
            || matches!(self.via, Via::Peer(_))
            || !matches!(self.scope, Scope::Full | Scope::ReadOnly)
    }

    pub fn meta(&self) -> Result<MetaPrincipal, NotDelegated> {
        let actor = self
            .actor
            .as_deref()
            .map(|actor| {
                Ok(MetaActor {
                    id: actor.id,
                    login: actor.login.clone(),
                    level: actor.level,
                    via: ActorVia::try_from(&actor.via)?,
                })
            })
            .transpose()?;
        Ok(MetaPrincipal {
            id: self.id,
            login: self.login.clone(),
            level: self.level,
            account: self.account_id,
            actor,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: Id,
    pub kind: String,
    pub parent_id: Option<Id>,
    pub path: String,
    pub state: AccountState,
    pub external_id: Option<String>,
    pub origin: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AccountState {
    Active,
    Suspended,
    Deleting,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn alice() -> Principal {
        Principal {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9A1".parse().unwrap(),
            login: "alice".into(),
            level: Level::User,
            account_id: "01J8A0000000000000000000A1".parse().unwrap(),
            role: "owner".into(),
            actor: Some(Box::new(Principal {
                id: "01J8A0000000000000000000B2".parse().unwrap(),
                login: "root".into(),
                level: Level::Admin,
                account_id: "01J8A0000000000000000000A0".parse().unwrap(),
                role: "owner".into(),
                actor: None,
                scope: Scope::Full,
                assistant: None,
                via: Via::Su,
                external_id: None,
                origin: None,
                lang: "en".into(),
                grants: BTreeMap::new(),
            })),
            scope: Scope::Functions(vec!["dns.*".into()]),
            assistant: None,
            via: Via::Http,
            external_id: Some("client-42".into()),
            origin: Some("bill:01J9A".into()),
            lang: "ru".into(),
            grants: BTreeMap::new(),
        }
    }

    #[test]
    fn principal_round_trips_with_camel_case_names() {
        let wire = serde_json::to_value(alice()).unwrap();
        assert_eq!(wire["accountId"], json!("01J8A0000000000000000000A1"));
        assert_eq!(wire["externalId"], json!("client-42"));
        assert_eq!(wire["scope"], json!({ "functions": ["dns.*"] }));
        assert_eq!(wire["via"], json!("http"));
        assert_eq!(wire["actor"]["via"], json!("su"));
        assert_eq!(wire["actor"]["actor"], json!(null));
        let back: Principal = serde_json::from_value(wire).unwrap();
        assert_eq!(back, alice());
    }

    #[test]
    fn principal_projects_to_the_envelope_meta_shape() {
        let meta = serde_json::to_value(alice().meta().unwrap()).unwrap();
        assert_eq!(
            meta,
            json!({
                "id": "01J9Q3W6B1R8N5X2K4T7M0V9A1", "login": "alice", "level": "user",
                "account": "01J8A0000000000000000000A1",
                "actor": { "id": "01J8A0000000000000000000B2", "login": "root", "level": "admin", "via": "su" }
            })
        );
    }

    #[test]
    fn a_principal_is_narrowed_by_a_scope_of_functions_or_a_call_through_a_peer() {
        let mut principal = alice();
        assert!(principal.is_narrowed());
        principal.scope = Scope::Full;
        assert!(!principal.is_narrowed());
        principal.scope = Scope::ReadOnly;
        assert!(!principal.is_narrowed());
        principal.scope = Scope::Peer(PeerScope {
            functions: vec!["svc.*".into()],
            level: Level::Admin,
            on_behalf: false,
        });
        assert!(principal.is_narrowed());
        principal.scope = assistant(false, false);
        assert!(principal.is_narrowed());
        principal.scope = Scope::Full;
        principal.via = Via::Peer("01J9A0000000000000000000A1".parse().unwrap());
        assert!(principal.is_narrowed());
        for via in [Via::Su, Via::Socket, Via::Internal] {
            principal.via = via;
            assert!(!principal.is_narrowed());
        }
        principal.assistant = Some(mark(true, true));
        assert!(principal.is_narrowed());
    }

    #[test]
    fn a_call_is_of_an_assistant_by_its_mark_its_scope_or_the_one_it_acts_for() {
        let token = mark(false, false).token;
        let person = alice();
        assert!(!person.is_assistant());
        let mut marked = person.clone();
        marked.assistant = Some(mark(false, false));
        let mut scoped = person.clone();
        scoped.scope = assistant(false, false);
        let mut acting = person;
        acting.actor = Some(Box::new(marked.clone()));
        for principal in [marked, scoped, acting] {
            assert_eq!(principal.assistant_token(), Some(token));
            assert!(principal.is_assistant());
        }
    }

    #[test]
    fn the_mark_of_an_assistant_travels_with_a_principal_and_is_absent_from_every_other() {
        let mut marked = alice();
        let plain = serde_json::to_value(&marked).unwrap();
        assert!(plain.get("assistant").is_none());
        assert_eq!(
            serde_json::from_value::<Principal>(plain).unwrap(),
            marked,
            "a principal stored before the mark reads as an unmarked one"
        );
        marked.assistant = Some(mark(true, false));
        let wire = serde_json::to_value(&marked).unwrap();
        assert_eq!(
            wire["assistant"],
            json!({ "token": "01J9A0000000000000000000A1", "change": true, "remove": false })
        );
        assert_eq!(serde_json::from_value::<Principal>(wire).unwrap(), marked);
    }

    #[test]
    fn via_with_a_payload_serialises_as_a_tagged_object() {
        let peer: Id = "01J9A0000000000000000000A1".parse().unwrap();
        assert_eq!(
            serde_json::to_value(Via::Peer(peer)).unwrap(),
            json!({ "peer": "01J9A0000000000000000000A1" })
        );
        assert_eq!(
            serde_json::to_value(Via::Plugin("acme-sync".into())).unwrap(),
            json!({ "plugin": "acme-sync" })
        );
    }

    #[test]
    fn actor_via_is_the_delegation_mechanism_of_the_actor() {
        let peer: Id = "01J9A0000000000000000000A1".parse().unwrap();
        assert_eq!(ActorVia::try_from(&Via::Su).unwrap(), ActorVia::Su);
        assert_eq!(ActorVia::try_from(&Via::Socket).unwrap(), ActorVia::Socket);
        assert_eq!(
            ActorVia::try_from(&Via::Peer(peer)).unwrap(),
            ActorVia::Peer
        );
        assert_eq!(
            serde_json::to_value(ActorVia::Socket).unwrap(),
            json!("socket")
        );
        for via in [Via::Http, Via::Plugin("acme-sync".into()), Via::Internal] {
            assert!(ActorVia::try_from(&via).is_err());
        }
    }

    #[test]
    fn actor_via_on_the_wire_accepts_only_su_socket_and_peer() {
        for value in ["su", "socket", "peer"] {
            assert!(serde_json::from_value::<ActorVia>(json!(value)).is_ok());
        }
        for value in ["http", "plugin", "internal", "telnet"] {
            assert!(serde_json::from_value::<ActorVia>(json!(value)).is_err());
            let actor = json!({
                "id": "01J8A0000000000000000000B2", "login": "root", "level": "admin", "via": value
            });
            assert!(serde_json::from_value::<MetaActor>(actor).is_err());
        }
    }

    #[test]
    fn meta_refuses_an_actor_that_arrived_without_delegation() {
        let mut principal = alice();
        let actor = principal.actor.as_deref_mut().unwrap();
        actor.via = Via::Http;
        let error = principal.meta().unwrap_err();
        assert_eq!(error.0, Via::Http);
    }

    #[test]
    fn a_mask_is_an_exact_name_or_a_prefix_ending_in_dot_star() {
        assert!(mask_matches("dns.zone.edit", "dns.zone.edit"));
        assert!(!mask_matches("dns.zone.edit", "dns.zone.list"));
        assert!(!mask_matches("dns.zone", "dns.zone.edit"));
        assert!(mask_matches("svc.*", "svc.order"));
        assert!(mask_matches("svc.*", "svc.order.list"));
        assert!(!mask_matches("svc.*", "svc"));
        assert!(!mask_matches("svc.*", "svc."));
        assert!(!mask_matches("svc.*", "svcs.order"));
        assert!(!mask_matches("*", "svc.order"));
        for mask in ["svc.*", "svc.order", "keel.account_2.list", "a"] {
            assert!(is_mask(mask), "{mask}");
        }
        for mask in [
            "", "*", ".*", "svc.", "svc..x", "Svc.x", "svc.*.x", "svc x", "svc.**",
        ] {
            assert!(!is_mask(mask), "{mask}");
        }
    }

    fn mark(change: bool, remove: bool) -> AssistantScope {
        AssistantScope {
            token: "01J9A0000000000000000000A1".parse().unwrap(),
            change,
            remove,
        }
    }

    fn assistant(change: bool, remove: bool) -> Scope {
        Scope::Assistant(mark(change, remove))
    }

    #[test]
    fn an_assistant_scope_admits_no_name_contains_no_scope_and_writes_only_with_a_right() {
        let reading = assistant(false, false);
        assert!(!reading.admits("keel.account.list"));
        assert!(!reading.admits_write());
        assert!(assistant(true, false).admits_write());
        assert!(assistant(false, true).admits_write());
        for other in [
            Scope::Full,
            Scope::ReadOnly,
            Scope::Functions(Vec::new()),
            reading.clone(),
        ] {
            assert!(!assistant(true, true).contains(&other), "{other:?}");
        }
        assert!(!Scope::Functions(vec!["keel.*".into()]).contains(&reading));
        assert!(!Scope::ReadOnly.contains(&reading));
        for (change, remove) in [(false, false), (true, false), (false, true)] {
            let Scope::Assistant(token) = assistant(change, remove) else {
                panic!("an assistant scope");
            };
            assert!(token.holds(AssistantRight::Read));
            assert_eq!(token.holds(AssistantRight::Change), change);
            assert_eq!(token.holds(AssistantRight::Remove), remove);
        }
    }

    #[test]
    fn a_functions_scope_admits_its_masks_and_read_only_refuses_writes() {
        let scoped = Scope::Functions(vec!["keel.account.list".into(), "svc.*".into()]);
        assert!(scoped.admits("keel.account.list"));
        assert!(scoped.admits("svc.order.list"));
        assert!(!scoped.admits("keel.principal.list"));
        assert!(scoped.admits_write());
        assert!(Scope::Full.admits("anything.at.all"));
        assert!(Scope::Full.admits_write());
        assert!(Scope::ReadOnly.admits("anything.at.all"));
        assert!(!Scope::ReadOnly.admits_write());
        assert!(!Scope::Functions(Vec::new()).admits("keel.account.list"));
    }

    #[test]
    fn a_scope_contains_another_only_when_every_mask_is_covered() {
        let full = Scope::Full;
        let keel = Scope::Functions(vec!["keel.*".into()]);
        let list = Scope::Functions(vec!["keel.account.list".into()]);
        let accounts = Scope::Functions(vec!["keel.account.*".into()]);
        let auth = Scope::Functions(vec!["auth.*".into()]);
        assert!(full.contains(&full));
        assert!(full.contains(&keel));
        assert!(full.contains(&Scope::ReadOnly));
        assert!(!keel.contains(&full));
        assert!(keel.contains(&keel));
        assert!(keel.contains(&list));
        assert!(keel.contains(&accounts));
        assert!(!accounts.contains(&keel));
        assert!(!keel.contains(&auth));
        assert!(list.contains(&list));
        assert!(!list.contains(&accounts));
        assert!(!keel.contains(&Scope::ReadOnly));
        assert!(Scope::ReadOnly.contains(&Scope::ReadOnly));
        assert!(!Scope::ReadOnly.contains(&list));
        assert!(!Scope::ReadOnly.contains(&full));
        assert!(mask_covers("keel.*", "keel.*"));
        assert!(mask_covers("keel.*", "keel.account.*"));
        assert!(!mask_covers("keel.account.*", "keel.*"));
        assert!(!mask_covers("keel.account.list", "keel.account.*"));
        assert!(!mask_covers("keel.account.list", "keel.account.get"));
    }

    fn peer(functions: &[&str], level: Level, on_behalf: bool) -> Scope {
        Scope::Peer(PeerScope {
            functions: functions.iter().map(|mask| (*mask).to_owned()).collect(),
            level,
            on_behalf,
        })
    }

    #[test]
    fn a_peer_scope_travels_with_its_three_facets_and_admits_its_masks_alone() {
        let scope = peer(&["svc.*", "auth.key.issue"], Level::Admin, true);
        let wire = serde_json::to_value(&scope).unwrap();
        assert_eq!(
            wire,
            json!({ "peer": { "functions": ["svc.*", "auth.key.issue"], "level": "admin", "onBehalf": true } })
        );
        assert_eq!(serde_json::from_value::<Scope>(wire).unwrap(), scope);
        let without: Scope =
            serde_json::from_value(json!({ "peer": { "functions": [], "level": "service" } }))
                .unwrap();
        assert_eq!(without, peer(&[], Level::Service, false));
        assert!(scope.admits("svc.dns.zones.open"));
        assert!(scope.admits("auth.key.issue"));
        assert!(!scope.admits("auth.key.redeem"));
        assert!(!scope.admits("keel.account.list"));
        assert!(scope.admits_write());
        assert!(!peer(&[], Level::Admin, true).admits("svc.dns.zones.open"));
    }

    #[test]
    fn a_peer_scope_contains_narrower_masks_a_lower_ceiling_and_on_behalf_only_when_granted_and_masks_cover_it()
     {
        let wide = peer(&["svc.*", "auth.key.issue"], Level::Admin, true);
        let narrow = peer(&["svc.dns.*"], Level::User, false);
        assert!(wide.contains(&narrow));
        assert!(!narrow.contains(&wide));
        assert!(!wide.contains(&peer(&["svc.*"], Level::Owner, false)));
        assert!(!peer(&["svc.*"], Level::Admin, false).contains(&peer(
            &["svc.*"],
            Level::Admin,
            true
        )));
        assert!(wide.contains(&Scope::Functions(vec!["svc.dns.zones.open".into()])));
        assert!(!wide.contains(&Scope::Functions(vec!["keel.*".into()])));
        assert!(!wide.contains(&Scope::Full));
        assert!(!wide.contains(&Scope::ReadOnly));
        assert!(Scope::Full.contains(&wide));
        assert!(Scope::Functions(vec!["svc.*".into()]).contains(&narrow));
        assert!(!Scope::Functions(vec!["keel.*".into()]).contains(&narrow));
        assert!(!Scope::ReadOnly.contains(&narrow));
    }

    #[test]
    fn unknown_scope_via_and_account_state_fail_to_deserialise() {
        assert!(serde_json::from_value::<Scope>(json!("everything")).is_err());
        assert!(serde_json::from_value::<Via>(json!("telnet")).is_err());
        assert!(serde_json::from_value::<AccountState>(json!("closed")).is_err());
    }

    #[test]
    fn account_round_trips() {
        let account = Account {
            id: "01J8A0000000000000000000A1".parse().unwrap(),
            kind: "reseller".into(),
            parent_id: Some("01J8A0000000000000000000A0".parse().unwrap()),
            path: "/01J8A0000000000000000000A1/".into(),
            state: AccountState::Active,
            external_id: None,
            origin: None,
        };
        let wire = serde_json::to_value(&account).unwrap();
        assert_eq!(wire["parentId"], json!("01J8A0000000000000000000A0"));
        assert_eq!(wire["state"], json!("active"));
        assert_eq!(serde_json::from_value::<Account>(wire).unwrap(), account);
    }
}
