use std::collections::BTreeSet;
use std::fmt;

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel_kube_client::account::{self, CustomKind};
use keel_kube_client::catalog::{self, Change, Entry};
use keel_kube_client::{Error, Namespace, ObjectName, Scope};

use crate::access::{Granted, Refused, Rights};
use crate::api::{CLUSTER_PARAM, CONNECTED, scoped_cluster};
use crate::cluster_page::{OVERVIEW, key_alone};
use crate::custom_kinds::Declared;
use crate::edit::EDIT;
use crate::namespace_facts::NAMESPACE;
use crate::object_facts::{NODE, POD};
use crate::rights::RIGHTS;
use crate::showing::Showing;
use crate::{cluster, probe};

pub(crate) const ERROR_ADDRESS: &str = "kube.object.error.address";
pub(crate) const ERROR_KIND: &str = "kube.custom.error.kind";
pub(crate) const REASON_KIND: &str = "kube.object.action.kind";
const ERROR_CLUSTER: &str = "kube.object.error.cluster";
const UNCHECKED: &str = "kube.cluster.error.polling";
const REFUSAL: &str = "kube.object.refusal";
const UPDATE_RIGHTS: &str = "kube.object.view.updateRights";
const EDIT_CLUSTER: &str = "kube.object.view.editCluster";
const OPEN_CLUSTER: &str = "kube.object.view.openCluster";
const ADDRESS_CAP: usize = 512;
const UID_CAP: usize = 128;
pub(crate) const ROW_CAP: usize = ADDRESS_CAP + 1 + UID_CAP;
const PLACES_CAP: usize = 20;
const KIND_CAP: usize = 253;
pub(crate) const KIND_PARAM: &str = "kind";
const SECRET: &str = "secret";
const LEFT_OUT: &str = "left_out";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressKind {
    Known(&'static Entry),
    Custom(CustomKind),
}

#[derive(Clone, Copy)]
pub enum Sought<'k> {
    Known(&'k Entry),
    Custom(&'k Declared),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Making {
    Any,
    Known(&'static Entry),
    Custom,
    Unknown,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Spot<'s> {
    Open,
    Whole(&'s str),
    In(&'s Namespace),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectAddress {
    pub cluster: Id,
    pub kind: AddressKind,
    pub namespace: Option<Namespace>,
    pub name: ObjectName,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectRow {
    pub address: ObjectAddress,
    pub uid: String,
}

impl Making {
    pub(crate) fn is_secret(self) -> bool {
        matches!(self, Self::Known(entry) if entry.id == SECRET)
    }
}

impl AddressKind {
    pub(crate) fn read(text: &str) -> Option<Self> {
        if text.contains('.') {
            custom_kind(text).map(Self::Custom)
        } else {
            catalog::by_id(text).map(Self::Known)
        }
    }

    pub(crate) fn resource(&self) -> (&str, &str) {
        match self {
            Self::Known(entry) => (entry.group, entry.plural),
            Self::Custom(own) => (own.group(), own.plural()),
        }
    }

    pub(crate) fn is_secret(&self) -> bool {
        matches!(self, Self::Known(entry) if entry.id == SECRET)
    }

    fn is_pod(&self) -> bool {
        matches!(self, Self::Known(entry) if entry.id == POD)
    }

    fn is_namespace(&self) -> bool {
        matches!(self, Self::Known(entry) if entry.id == NAMESPACE)
    }

    fn is_seen_anywhere(&self) -> bool {
        matches!(self, Self::Known(entry) if account::is_seen_from_namespaces(entry))
    }
}

impl fmt::Display for AddressKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Known(entry) => f.write_str(entry.id),
            Self::Custom(own) => write!(f, "{own}"),
        }
    }
}

impl<'k> From<&'k Entry> for Sought<'k> {
    fn from(entry: &'k Entry) -> Self {
        Self::Known(entry)
    }
}

impl<'k> From<&'k Declared> for Sought<'k> {
    fn from(own: &'k Declared) -> Self {
        Self::Custom(own)
    }
}

impl Sought<'_> {
    fn is(self, id: &str) -> bool {
        matches!(self, Self::Known(entry) if entry.id == id)
    }

    fn is_namespaced(self) -> bool {
        match self {
            Self::Known(entry) => entry.namespaced,
            Self::Custom(own) => own.is_namespaced(),
        }
    }

    fn is_seen_anywhere(self) -> bool {
        matches!(self, Self::Known(entry) if account::is_seen_from_namespaces(entry))
    }
}

impl ObjectAddress {
    pub(crate) fn custom(
        cluster: Id,
        kind: &Declared,
        namespace: Option<Namespace>,
        name: ObjectName,
    ) -> Option<Self> {
        let address = Self {
            cluster,
            kind: AddressKind::Custom(kind.name().clone()),
            namespace,
            name,
        };
        let is_placed = address.namespace.is_some() == kind.is_namespaced();
        (is_placed && address.holds()).then_some(address)
    }

    pub(crate) fn of(
        cluster: Id,
        kind: &'static Entry,
        namespace: Option<Namespace>,
        name: ObjectName,
    ) -> Option<Self> {
        let address = Self {
            cluster,
            kind: AddressKind::Known(kind),
            namespace,
            name,
        };
        address.holds().then_some(address)
    }

    pub fn parse(text: &str) -> Result<Self> {
        Self::read(text).ok_or_else(|| misplaced("id"))
    }

    pub(crate) fn is_secret_of_keel(&self) -> bool {
        self.kind.is_secret() && self.is_beside_the_key_of_keel()
    }

    fn is_beside_the_key_of_keel(&self) -> bool {
        self.namespace.as_ref().map(Namespace::as_str) == Some(account::NAMESPACE)
    }

    fn read(text: &str) -> Option<Self> {
        let mut parts = text.splitn(4, '/');
        let (cluster, kind) = (parts.next()?, parts.next()?);
        let (namespace, name) = (parts.next()?, parts.next()?);
        let address = Self {
            cluster: cluster.parse().ok()?,
            kind: AddressKind::read(kind)?,
            namespace: match namespace {
                "" => None,
                text => Some(Namespace::parse(text).ok()?),
            },
            name: ObjectName::parse(name).ok()?,
        };
        address.holds().then_some(address)
    }

    fn holds(&self) -> bool {
        let placed = match &self.kind {
            AddressKind::Known(entry) => entry.namespaced == self.namespace.is_some(),
            AddressKind::Custom(_) => true,
        };
        placed && self.to_string().len() <= ADDRESS_CAP
    }
}

impl fmt::Display for ObjectAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let namespace = self.namespace.as_ref().map_or("", Namespace::as_str);
        write!(
            f,
            "{}/{}/{namespace}/{}",
            self.cluster, self.kind, self.name
        )
    }
}

impl ObjectRow {
    pub fn parse(text: &str) -> Result<Self> {
        Self::read(text).ok_or_else(|| misplaced("id"))
    }

    fn read(text: &str) -> Option<Self> {
        let (end, _) = text.match_indices('/').nth(3)?;
        let (address, uid) = (&text[..end], &text[end + 1..]);
        let fits =
            (1..=UID_CAP).contains(&uid.len()) && uid.bytes().all(|byte| byte.is_ascii_graphic());
        fits.then_some(())?;
        Some(Self {
            address: ObjectAddress::read(address)?,
            uid: uid.to_owned(),
        })
    }
}

impl fmt::Display for ObjectRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.address, self.uid)
    }
}

pub(crate) fn chosen_cluster(scope: &Map<String, Value>) -> Result<String> {
    scoped_cluster(scope).ok_or_else(|| KeelError::validation(ERROR_CLUSTER).field("scope.cluster"))
}

pub(crate) fn chosen_kind(scope: &Map<String, Value>) -> Result<CustomKind> {
    scope
        .get(KIND_PARAM)
        .and_then(Value::as_str)
        .and_then(custom_kind)
        .ok_or_else(foreign_kind)
}

pub(crate) fn foreign_kind() -> KeelError {
    KeelError::validation(ERROR_KIND).field(format!("scope.{KIND_PARAM}"))
}

fn custom_kind(text: &str) -> Option<CustomKind> {
    let (plural, group) = text.split_once('.')?;
    let own = CustomKind::new(group, plural).ok()?;
    (text.len() <= KIND_CAP).then_some(own)
}

fn misplaced(field: &str) -> KeelError {
    KeelError::validation(ERROR_ADDRESS).field(field)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Outdated,
    Foreign {
        verb: &'static str,
        resource: String,
        group: String,
    },
    Outside,
    LeftOut,
    NothingRead,
    SecretsOff,
    TerminalOff,
    TerminalOwn,
    CreateViewOnly,
    CreateFull,
    CreateUnknown,
    CreateOwn,
    CreateUnseen,
    Kind,
    Closed,
    Absent,
    Silent(String),
}

impl Refusal {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Outdated => "outdated",
            Self::Foreign { .. } => "foreign",
            Self::Outside => "outside",
            Self::LeftOut => LEFT_OUT,
            Self::NothingRead => "nothing_read",
            Self::SecretsOff => "secrets_off",
            Self::TerminalOff => "terminal_off",
            Self::TerminalOwn => "terminal_own",
            Self::CreateViewOnly => "create_view_only",
            Self::CreateFull => "create_full",
            Self::CreateUnknown => "create_unknown",
            Self::CreateOwn => "create_own",
            Self::CreateUnseen => "create_unseen",
            Self::Kind => "kind",
            Self::Closed => "closed",
            Self::Absent => "absent",
            Self::Silent(_) => "silent",
        }
    }

    fn text_key(&self) -> String {
        match self {
            Self::Kind => REASON_KIND.to_owned(),
            _ => format!("{REFUSAL}.{}.text", self.reason()),
        }
    }

    fn missing_right(&self) -> Vec<(&'static str, &str)> {
        match self {
            Self::Foreign {
                verb,
                resource,
                group,
            } => {
                let group = if group.is_empty() { "\"\"" } else { group };
                vec![
                    ("verb", *verb),
                    ("resource", resource.as_str()),
                    ("group", group),
                ]
            }
            _ => Vec::new(),
        }
    }

    pub fn words(&self, texts: &dyn Texts, lang: &str) -> [String; 2] {
        let said = |key: &str, params: &Value| {
            texts
                .text(lang, key, params)
                .unwrap_or_else(|| key.to_owned())
        };
        let mut params = json!({});
        for (name, value) in self.missing_right() {
            params[name] = json!(value);
        }
        if let Self::Silent(reason) = self {
            params["reason"] = json!(said(reason, &json!({})));
        }
        let title = format!("{REFUSAL}.{}.title", self.reason());
        [title, self.text_key()].map(|key| said(&key, &params))
    }

    pub(crate) fn is_chosen(&self) -> bool {
        matches!(self, Self::Outside | Self::LeftOut | Self::NothingRead)
    }

    pub(crate) fn notice(&self, cluster: Id, texts: &dyn Texts, lang: &str) -> Notice {
        let [title, text] = self.words(texts, lang);
        let (label, screen, param) = match self {
            Self::Outdated => (UPDATE_RIGHTS, RIGHTS, CLUSTER_PARAM),
            Self::Outside
            | Self::LeftOut
            | Self::NothingRead
            | Self::SecretsOff
            | Self::TerminalOff
            | Self::CreateViewOnly
            | Self::CreateFull => (EDIT_CLUSTER, EDIT, "id"),
            Self::Foreign { .. }
            | Self::TerminalOwn
            | Self::CreateUnknown
            | Self::CreateOwn
            | Self::CreateUnseen
            | Self::Kind
            | Self::Closed
            | Self::Absent
            | Self::Silent(_) => (OPEN_CLUSTER, OVERVIEW, CLUSTER_PARAM),
        };
        let tone = match self {
            Self::Absent => NoticeTone::Info,
            _ => NoticeTone::Warning,
        };
        let label = texts
            .text(lang, label, &json!({}))
            .unwrap_or_else(|| label.to_owned());
        Notice::new(title).tone(tone).text(text).open(
            label,
            screen,
            [(param.to_owned(), json!(cluster))],
        )
    }
}

impl From<Refused> for Refusal {
    fn from(refused: Refused) -> Self {
        Self::Silent(refused.key().to_owned())
    }
}

impl From<Refusal> for KeelError {
    fn from(refusal: Refusal) -> Self {
        if let Refusal::Silent(reason) = refusal {
            return KeelError::unavailable(reason);
        }
        let key = refusal.text_key();
        let error = match refusal {
            Refusal::Outside
            | Refusal::LeftOut
            | Refusal::NothingRead
            | Refusal::TerminalOff
            | Refusal::TerminalOwn
            | Refusal::CreateViewOnly
            | Refusal::CreateFull
            | Refusal::CreateUnknown
            | Refusal::CreateOwn
            | Refusal::CreateUnseen
            | Refusal::Closed => KeelError::forbidden(key),
            Refusal::Kind => KeelError::validation(key),
            _ => KeelError::unavailable(key),
        };
        refusal
            .missing_right()
            .into_iter()
            .fold(error, |error, (name, value)| error.param(name, value))
    }
}

#[derive(Clone)]
pub struct Gate {
    row: cluster::Model,
    granted: Result<Granted, Refused>,
}

impl Gate {
    pub async fn read(db: &Db, cluster: Id) -> Result<Self> {
        Self::find(db, cluster)
            .await?
            .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
    }

    pub(crate) async fn chosen(db: &Db, scope: &Map<String, Value>) -> Result<Option<(Id, Self)>> {
        let given = chosen_cluster(scope)?;
        let Ok(cluster) = given.parse::<Id>() else {
            return Ok(None);
        };
        Ok(Self::find(db, cluster).await?.map(|gate| (cluster, gate)))
    }

    pub async fn find(db: &Db, cluster: Id) -> Result<Option<Self>> {
        let row = cluster::Entity::find_by_id(cluster.to_string())
            .one(db)
            .await?;
        Ok(row.map(Self::of))
    }

    pub async fn object(
        db: &Db,
        address: &ObjectAddress,
        cluster: Option<Id>,
    ) -> Result<Result<Self, Refusal>> {
        if cluster.is_some_and(|cluster| cluster != address.cluster) {
            return Err(misplaced("cluster"));
        }
        if address.kind.is_secret() {
            return Err(misplaced("id"));
        }
        let gate = Self::read(db, address.cluster).await?;
        Ok(gate.sees(address).map(|()| gate))
    }

    pub(crate) async fn secret(
        db: &Db,
        address: &ObjectAddress,
        cluster: Option<Id>,
    ) -> Result<Result<Self, Refusal>> {
        if cluster.is_some_and(|cluster| cluster != address.cluster) {
            return Err(misplaced("cluster"));
        }
        if !address.kind.is_secret() {
            return Err(misplaced("id"));
        }
        let gate = Self::read(db, address.cluster).await?;
        Ok(gate.sees_secret(address).map(|()| gate))
    }

    pub(crate) fn of(row: cluster::Model) -> Self {
        Self {
            granted: Granted::stored(&row),
            row,
        }
    }

    pub(crate) fn row(&self) -> &cluster::Model {
        &self.row
    }

    pub fn id(&self) -> &str {
        &self.row.id
    }

    pub fn name(&self) -> &str {
        &self.row.name
    }

    pub fn silence(&self) -> Option<Refusal> {
        let reason = || key_alone(self.row.error.as_deref().unwrap_or(UNCHECKED));
        (self.row.state != CONNECTED).then(|| Refusal::Silent(reason()))
    }

    pub fn permitted(&self) -> Result<Scope, Refusal> {
        Ok(self.granted()?.permitted())
    }

    pub fn reading(&self) -> Result<Scope, Refusal> {
        Ok(self.granted()?.reading())
    }

    pub fn readable(&self) -> Result<Scope, Refusal> {
        some(self.reading()?)
    }

    pub fn list<'k>(
        &self,
        kind: impl Into<Sought<'k>>,
        asked: &BTreeSet<Namespace>,
    ) -> Result<Scope, Refusal> {
        let kind: Sought<'_> = kind.into();
        let granted = self.granted()?;
        if kind.is(NAMESPACE) {
            self.readable()?;
            return Ok(granted.reads.clone());
        }
        let rights = self.rights(kind)?;
        if !kind.is_namespaced() {
            let is_seen = rights == Scope::All || kind.is_seen_anywhere();
            return is_seen.then_some(Scope::All).ok_or(Refusal::Outside);
        }
        let read = some(self.within(kind)?)?;
        if asked.is_empty() {
            return Ok(read);
        }
        let wanted = narrowed(&rights, read.clone(), asked)?;
        Ok(if is_wide(&rights, &wanted) {
            read
        } else {
            wanted
        })
    }

    pub(crate) fn within<'k>(&self, kind: impl Into<Sought<'k>>) -> Result<Scope, Refusal> {
        Ok(self.rights(kind)?.common(self.granted()?.reads.clone()))
    }

    pub(crate) fn way<'k>(
        &self,
        kind: impl Into<Sought<'k>>,
        wanted: &Scope,
    ) -> Result<Scope, Refusal> {
        let kind: Sought<'_> = kind.into();
        let is_whole = !kind.is_namespaced() || is_wide(&self.rights(kind)?, wanted);
        Ok(if is_whole { Scope::All } else { wanted.clone() })
    }

    pub(crate) fn spread<'k>(
        &self,
        kind: impl Into<Sought<'k>>,
        asked: &BTreeSet<Namespace>,
    ) -> Option<Scope> {
        let kind: Sought<'_> = kind.into();
        let rights = self.rights(kind).ok()?;
        let reads = self.granted().ok()?.reads.clone();
        let chosen = if asked.is_empty() {
            reads
        } else {
            reads.common(Scope::Named(asked.clone()))
        };
        (kind.is_namespaced() && is_wide(&rights, &chosen)).then_some(chosen)
    }

    fn rights<'k>(&self, kind: impl Into<Sought<'k>>) -> Result<Scope, Refusal> {
        let kind: Sought<'_> = kind.into();
        let granted = self.granted()?;
        if !kind.is(SECRET) {
            return Ok(granted.permitted());
        }
        granted
            .secrets
            .then(|| granted.scope.clone())
            .ok_or(Refusal::SecretsOff)
    }

    pub fn refusal(&self, error: &Error) -> Refusal {
        match error.cause() {
            Error::Forbidden { .. } if self.row.own_account => Refusal::Outdated,
            Error::Forbidden { verb, resource, .. } => {
                let (plural, group) = resource.split_once('.').unwrap_or((resource.as_str(), ""));
                Refusal::Foreign {
                    verb,
                    resource: plural.to_owned(),
                    group: group.to_owned(),
                }
            }
            Error::NotFound { .. } => Refusal::Absent,
            Error::Closed => Refusal::Closed,
            _ => Refusal::Silent(probe::reason(error)),
        }
    }

    pub(crate) fn opens(&self, address: &ObjectAddress) -> bool {
        let is_node = matches!(&address.kind, AddressKind::Known(entry) if entry.id == NODE);
        let is_read = !is_node || self.row.own_account || self.row.nodes.is_some();
        !address.kind.is_secret() && is_read && self.sees(address).is_ok()
    }

    fn sees(&self, address: &ObjectAddress) -> Result<(), Refusal> {
        let granted = self.granted()?;
        let rights = granted.permitted();
        if let Some(namespace) = &address.namespace {
            return placed(&rights, &granted.reads, namespace);
        }
        if rights != Scope::All && !address.kind.is_seen_anywhere() {
            return Err(Refusal::Outside);
        }
        let own = Namespace::parse(address.name.as_str()).ok();
        if address.kind.is_namespace() && !granted.reads.keeps(own.as_ref()) {
            return Err(Refusal::LeftOut);
        }
        Ok(())
    }

    fn sees_secret(&self, address: &ObjectAddress) -> Result<(), Refusal> {
        let granted = self.granted()?;
        if !granted.secrets {
            return Err(Refusal::SecretsOff);
        }
        let namespace = address.namespace.as_ref().ok_or(Refusal::Outside)?;
        placed(&granted.scope, &granted.reads, namespace)
    }

    pub fn secrets(&self) -> Result<Scope, Refusal> {
        some(self.granted()?.secrets().ok_or(Refusal::SecretsOff)?)
    }

    pub fn secrets_shown(&self, showing: &Showing) -> Result<Scope, Refusal> {
        let read = self.secrets()?;
        match showing.names() {
            None => Ok(read),
            Some(asked) => narrowed(&self.granted()?.scope, read, asked),
        }
    }

    pub(crate) fn terminal(&self, pod: &ObjectAddress) -> Result<Scope, Refusal> {
        if !pod.kind.is_pod() {
            return Err(Refusal::Kind);
        }
        if pod.is_beside_the_key_of_keel() {
            return Err(Refusal::TerminalOwn);
        }
        let granted = self.granted()?;
        let given = granted.terminal().ok_or(Refusal::TerminalOff)?;
        let namespace = pod.namespace.as_ref().ok_or(Refusal::Outside)?;
        placed(&granted.scope, &granted.reads, namespace)?;
        Ok(given)
    }

    pub(crate) fn creates(&self, kind: Making, spot: Spot<'_>) -> Result<(), Refusal> {
        let entry = match kind {
            Making::Unknown => return Err(Refusal::CreateUnknown),
            Making::Known(entry) => Some(entry),
            Making::Any | Making::Custom => None,
        };
        let is = |id: &str| entry.is_some_and(|entry| entry.id == id);
        let is_of_keel = match spot {
            Spot::Open => false,
            Spot::Whole(name) => is(NAMESPACE) && name == account::NAMESPACE,
            Spot::In(namespace) => namespace.as_str() == account::NAMESPACE,
        };
        if is_of_keel {
            return Err(Refusal::CreateOwn);
        }
        let granted = self.granted()?;
        let is_given = match (granted.rights, kind) {
            (Rights::View, _) => return Err(Refusal::CreateViewOnly),
            (Rights::Work, Making::Known(entry)) => entry.change == Change::Work,
            (Rights::Work, Making::Custom | Making::Unknown) => false,
            (Rights::Work, Making::Any) | (Rights::Full, _) => true,
        };
        if !is_given {
            return Err(Refusal::CreateFull);
        }
        if is(SECRET) {
            self.secrets()?;
        }
        let is_whole =
            matches!(spot, Spot::Whole(_)) || entry.is_some_and(|entry| !entry.namespaced);
        if is_whole && granted.scope != Scope::All {
            return Err(Refusal::Outside);
        }
        match spot {
            Spot::In(namespace) => placed(&granted.scope, &granted.reads, namespace),
            Spot::Whole(name) if is(NAMESPACE) => {
                let own = Namespace::parse(name).ok();
                let is_read = granted.reads.keeps(own.as_ref());
                is_read.then_some(()).ok_or(Refusal::LeftOut)
            }
            Spot::Whole(_) | Spot::Open => Ok(()),
        }
    }

    fn granted(&self) -> Result<&Granted, Refusal> {
        self.granted.as_ref().map_err(|refused| (*refused).into())
    }
}

fn some(scope: Scope) -> Result<Scope, Refusal> {
    if scope.is_empty() {
        Err(Refusal::NothingRead)
    } else {
        Ok(scope)
    }
}

fn narrowed(rights: &Scope, read: Scope, asked: &BTreeSet<Namespace>) -> Result<Scope, Refusal> {
    let asked = Scope::Named(asked.clone());
    if rights.clone().common(asked.clone()).is_empty() {
        return Err(Refusal::Outside);
    }
    let wanted = read.common(asked);
    if wanted.is_empty() {
        Err(Refusal::LeftOut)
    } else {
        Ok(wanted)
    }
}

pub(crate) fn is_wide(rights: &Scope, wanted: &Scope) -> bool {
    match (rights, wanted) {
        (Scope::All, Scope::Named(names)) => names.len() > PLACES_CAP,
        (Scope::All, Scope::All | Scope::Except(_)) | (Scope::Named(_) | Scope::Except(_), _) => {
            false
        }
    }
}

pub(crate) fn placed(rights: &Scope, reads: &Scope, namespace: &Namespace) -> Result<(), Refusal> {
    if !rights.covers(namespace) {
        Err(Refusal::Outside)
    } else if !reads.covers(namespace) {
        Err(Refusal::LeftOut)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use keel::types::ErrorCode;

    use super::*;
    use crate::custom_kinds;

    const HOME: &str = "00000000000000000000000001";

    struct Keys;

    impl Texts for Keys {
        fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
            Some(format!("{key} {params}"))
        }
    }

    fn gate(access: &str, namespaces: &[&str]) -> Gate {
        Gate::of(cluster::Model {
            namespaces: (!namespaces.is_empty()).then(|| json!(namespaces)),
            ..cluster::sample(access)
        })
    }

    fn choosing(access: &str, namespaces: &[&str], mode: &str, names: &[&str]) -> Gate {
        Gate::of(cluster::Model {
            secrets: true,
            reads: Some(json!({ "mode": mode, "namespaces": names })),
            ..gate(access, namespaces).row
        })
    }

    fn kind(id: &str) -> &'static Entry {
        catalog::by_id(id).expect("a kind of the catalogue")
    }

    fn named(names: &[&str]) -> BTreeSet<Namespace> {
        names
            .iter()
            .map(|name| Namespace::parse(name).expect("a namespace"))
            .collect()
    }

    fn forbidden(resource: &str) -> Error {
        Error::Forbidden {
            verb: "list",
            resource: resource.to_owned(),
            namespace: None,
            text: String::new(),
        }
    }

    #[test]
    fn an_address_is_read_back_as_it_was_written() {
        for text in [
            "config_map/shop/settings",
            "cluster_role//system:node",
            "backups.example.com/shop/nightly",
            "backups.example.com//nightly",
        ] {
            let text = format!("{HOME}/{text}");
            let address = ObjectAddress::parse(&text).expect("an address");
            assert_eq!(address.to_string(), text);
            let row = ObjectRow::parse(&format!("{text}/u/1")).expect("a row");
            assert_eq!((&row.address, row.uid.as_str()), (&address, "u/1"));
            assert_eq!(row.to_string(), format!("{text}/u/1"));
        }
    }

    #[test]
    fn an_address_that_is_not_exact_is_refused() {
        let long = format!("config_map/{}/{}", "a".repeat(63), "é".repeat(126));
        assert!(ObjectAddress::parse(&format!("{HOME}/{long}")).is_ok());
        let longer = format!(
            "{}.{}/{}/{}",
            "a".repeat(63),
            "b".repeat(150),
            "c".repeat(63),
            "d".repeat(253)
        );
        for text in [
            "config_map/shop",
            "config_map//settings",
            "config_map/Shop/settings",
            "config_map/shop/",
            "config_map/shop/..",
            "config_map/shop/a/b",
            "config_map/shop/a%2fb",
            "cluster_role/shop/admin",
            "configmaps/shop/settings",
            "secrets./shop/key",
            "deployments.apps/shop/web",
            "secrets.example.com/shop/key",
            longer.as_str(),
        ] {
            let refused = ObjectAddress::parse(&format!("{HOME}/{text}")).expect_err(text);
            assert_eq!(refused.key(), ERROR_ADDRESS, "{text}");
        }
        assert!(ObjectAddress::parse("1/config_map/shop/settings").is_err());
        let long = "u".repeat(129);
        for uid in ["", "a b", "\u{202e}", long.as_str()] {
            let text = format!("{HOME}/config_map/shop/settings/{uid}");
            assert!(ObjectRow::parse(&text).is_err(), "{uid:?}");
        }
        assert!(ObjectRow::parse(&format!("{HOME}/config_map/shop/settings")).is_err());
    }

    #[test]
    fn a_kind_is_chosen_only_by_its_exact_name_outside_the_catalogue() {
        let chosen = |kind: Value| {
            let scope = json!({ "kind": kind });
            chosen_kind(scope.as_object().expect("a scope"))
        };
        let of_length = |last: usize| {
            let (part, last) = ("b".repeat(63), "c".repeat(last));
            format!("{part}.{part}.{part}.{last}")
        };
        let longest = of_length(61);
        for kind in [
            "backups.example.com",
            "2nd-tries.example",
            "verticalpodautoscalercheckpoints.autoscaling.k8s.io",
            longest.as_str(),
        ] {
            let own = chosen(json!(kind)).expect(kind);
            assert_eq!(own.to_string(), kind);
        }
        for kind in [
            json!(null),
            json!(7),
            json!(["backups.example.com"]),
            json!(""),
            json!("backups"),
            json!("backups."),
            json!(".example.com"),
            json!("secret"),
            json!("secrets"),
            json!("secrets."),
            json!("secrets.example.com"),
            json!("deployments.apps"),
            json!("roles.rbac.authorization.k8s.io"),
            json!("gateways.gateway.networking.k8s.io"),
            json!("helmreleases.helm.toolkit.fluxcd.io"),
            json!("backups.notification.toolkit.fluxcd.io"),
            json!("Backups.example.com"),
            json!(" backups.example.com"),
            json!("backups/status.example.com"),
            json!("backups.example.com/v1"),
            json!("backups.example%2ecom"),
            json!("backups..example.com"),
            json!("копии.example.com"),
            json!(of_length(62)),
        ] {
            let refused = chosen(kind.clone()).expect_err("a refusal");
            assert_eq!(refused.key(), ERROR_KIND, "{kind}");
            assert_eq!(refused.field_path(), Some("scope.kind"), "{kind}");
        }
        assert!(chosen_kind(&Map::new()).is_err());
    }

    #[test]
    fn a_kind_of_the_cluster_itself_passes_the_same_gate() {
        let (none, shop) = (BTreeSet::new(), named(&["shop"]));
        let (placed, whole) = (
            custom_kinds::sample("backups", true),
            custom_kinds::sample("plans", false),
        );
        let narrow = gate("view", &["shop", "front"]);
        assert_eq!(narrow.list(&whole, &none), Err(Refusal::Outside));
        assert_eq!(gate("view", &[]).list(&whole, &shop), Ok(Scope::All));
        let given = Scope::Named(named(&["front", "shop"]));
        assert_eq!(narrow.list(&placed, &none), Ok(given.clone()));
        assert_eq!(narrow.way(&placed, &given), Ok(given));
        let bank = named(&["bank"]);
        assert_eq!(narrow.list(&placed, &bank), Err(Refusal::Outside));
        let except = choosing("view", &[], "except", &["bank"]);
        assert_eq!(except.list(&placed, &bank), Err(Refusal::LeftOut));

        let cluster: Id = HOME.parse().expect("an id");
        let address = |own: &Declared, namespace: Option<&str>| {
            let namespace = namespace.map(|name| Namespace::parse(name).expect("a namespace"));
            let name = ObjectName::parse("nightly").expect("a name");
            ObjectAddress::custom(cluster, own, namespace, name).map(|own| own.to_string())
        };
        assert_eq!(
            address(&placed, Some("shop")),
            Some(format!("{HOME}/backups.example.com/shop/nightly"))
        );
        assert_eq!(
            address(&whole, None),
            Some(format!("{HOME}/plans.example.com//nightly"))
        );
        assert_eq!(address(&placed, None), None);
        assert_eq!(address(&whole, Some("shop")), None);
    }

    #[test]
    fn a_list_reads_no_wider_than_the_account_was_given() {
        let none = BTreeSet::new();
        let shop = named(&["shop"]);
        let whole = gate("view", &[]);
        assert_eq!(whole.list(kind("config_map"), &none), Ok(Scope::All));
        assert_eq!(
            whole.list(kind("config_map"), &shop),
            Ok(Scope::Named(shop.clone()))
        );
        let narrow = gate("view", &["shop", "front"]);
        assert_eq!(
            narrow.list(kind("config_map"), &none),
            Ok(Scope::Named(named(&["front", "shop"])))
        );
        assert_eq!(
            narrow.list(kind("config_map"), &named(&["bank", "shop"])),
            Ok(Scope::Named(shop))
        );
        assert_eq!(
            narrow.list(kind("config_map"), &named(&["bank"])),
            Err(Refusal::Outside)
        );
        let names: Vec<String> = (0..PLACES_CAP).map(|place| format!("n{place}")).collect();
        let mut many = named(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(
            whole.list(kind("config_map"), &many),
            Ok(Scope::Named(many.clone()))
        );
        many.extend(named(&["shop"]));
        assert_eq!(whole.list(kind("config_map"), &many), Ok(Scope::All));
        assert_eq!(
            narrow.list(kind("config_map"), &many),
            Ok(Scope::Named(named(&["shop"])))
        );
        assert_eq!(
            narrow.list(kind("cluster_role"), &none),
            Err(Refusal::Outside)
        );
        assert_eq!(narrow.list(kind("namespace"), &none), Ok(Scope::All));
        let working = gate("work", &["shop"]);
        assert_eq!(working.list(kind("cluster_role"), &none), Ok(Scope::All));
        let unread = Gate::of(cluster::sample("root"));
        assert_eq!(
            unread.list(kind("config_map"), &none),
            Err(Refusal::Silent("kube.cluster.error.credential".to_owned()))
        );
    }

    #[test]
    fn secrets_stay_closed_for_every_level_until_they_are_allowed() {
        let none = BTreeSet::new();
        for access in ["view", "work", "full"] {
            let closed = gate(access, &["shop"]);
            assert_eq!(
                closed.list(kind("secret"), &none),
                Err(Refusal::SecretsOff),
                "{access}"
            );
            let open = Gate::of(cluster::Model {
                secrets: true,
                ..closed.row
            });
            assert_eq!(
                open.list(kind("secret"), &none),
                Ok(Scope::Named(named(&["shop"]))),
                "{access}"
            );
        }
    }

    #[test]
    fn a_secret_is_seen_only_with_the_switch_and_in_the_given_namespaces() {
        let sees = |gate: &Gate, namespace: &str| {
            let address = format!("{HOME}/secret/{namespace}/db");
            gate.sees_secret(&ObjectAddress::parse(&address).expect("an address"))
        };
        for access in ["view", "work", "full"] {
            let closed = gate(access, &["shop"]);
            assert_eq!(sees(&closed, "shop"), Err(Refusal::SecretsOff), "{access}");
            let open = Gate::of(cluster::Model {
                secrets: true,
                ..closed.row
            });
            assert_eq!(sees(&open, "shop"), Ok(()), "{access}");
            assert_eq!(sees(&open, "bank"), Err(Refusal::Outside), "{access}");
        }
    }

    #[test]
    fn a_terminal_takes_its_own_switch_at_every_level_and_never_leaves_the_given_namespaces() {
        let terminal = |gate: &Gate, namespace: &str| {
            let address = format!("{HOME}/pod/{namespace}/web-1");
            gate.terminal(&ObjectAddress::parse(&address).expect("an address"))
        };
        for access in ["view", "work", "full"] {
            let closed = choosing(access, &["bank", "shop"], "except", &["bank"]);
            for namespace in ["shop", "bank", "blog"] {
                let refused = terminal(&closed, namespace);
                assert_eq!(refused, Err(Refusal::TerminalOff), "{access} {namespace}");
            }
            let open = |gate: Gate| {
                Gate::of(cluster::Model {
                    secrets: false,
                    terminal: true,
                    ..gate.row
                })
            };
            let narrow = open(closed);
            let shop = Scope::Named(named(&["shop"]));
            assert_eq!(terminal(&narrow, "shop"), Ok(shop), "{access}");
            assert_eq!(terminal(&narrow, "bank"), Err(Refusal::LeftOut), "{access}");
            assert_eq!(terminal(&narrow, "blog"), Err(Refusal::Outside), "{access}");
            let whole = open(gate(access, &[]));
            assert_eq!(terminal(&whole, "blog"), Ok(Scope::All), "{access}");
        }
        let unread = Gate::of(cluster::Model {
            terminal: true,
            ..cluster::sample("root")
        });
        assert!(matches!(terminal(&unread, "shop"), Err(Refusal::Silent(_))));
    }

    #[test]
    fn a_terminal_opens_only_in_a_pod_and_never_beside_the_key_of_keel() {
        let whole: &[&str] = &[];
        for access in ["view", "work", "full"] {
            for namespaces in [whole, &["keel-access", "shop"]] {
                for terminal in [false, true] {
                    let gate = Gate::of(cluster::Model {
                        secrets: true,
                        terminal,
                        ..gate(access, namespaces).row
                    });
                    for (text, expected) in [
                        ("pod/keel-access/web-1", Refusal::TerminalOwn),
                        ("deployment/shop/web", Refusal::Kind),
                        ("config_map/keel-access/web", Refusal::Kind),
                        ("node//one", Refusal::Kind),
                        ("pods.example.com/shop/web-1", Refusal::Kind),
                    ] {
                        let address = format!("{HOME}/{text}");
                        let address = ObjectAddress::parse(&address).expect("an address");
                        let refused = gate.terminal(&address);
                        assert_eq!(refused, Err(expected), "{access} {terminal} {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn an_object_is_created_only_where_the_level_and_the_namespaces_allow_it() {
        let creates = |gate: &Gate, text: &str| {
            let (kind, place) = text.split_once(' ').expect("a kind and a place");
            let kind = match kind {
                "any" => Making::Any,
                "custom" => Making::Custom,
                "unknown" => Making::Unknown,
                id => Making::Known(catalog::by_id(id).expect("a kind")),
            };
            let namespace = Namespace::parse(place);
            match (place.strip_prefix('/'), &namespace) {
                (Some(name), _) => gate.creates(kind, Spot::Whole(name)),
                (None, Ok(namespace)) => gate.creates(kind, Spot::In(namespace)),
                (None, Err(_)) => gate.creates(kind, Spot::Open),
            }
        };
        let view = gate("view", &[]);
        let work = gate("work", &["shop"]);
        let narrow = gate("full", &["shop"]);
        let whole = gate("full", &[]);
        let hiding = choosing("full", &[], "except", &["bank"]);
        for (gate, text, expected) in [
            (&view, "any *", Err(Refusal::CreateViewOnly)),
            (&view, "config_map shop", Err(Refusal::CreateViewOnly)),
            (&work, "any *", Ok(())),
            (&work, "deployment shop", Ok(())),
            (&work, "deployment bank", Err(Refusal::Outside)),
            (&work, "role shop", Err(Refusal::CreateFull)),
            (&work, "pod shop", Err(Refusal::CreateFull)),
            (&work, "custom *", Err(Refusal::CreateFull)),
            (&work, "namespace /new", Err(Refusal::CreateFull)),
            (&narrow, "role shop", Ok(())),
            (&narrow, "pod shop", Ok(())),
            (&narrow, "custom shop", Ok(())),
            (&narrow, "custom bank", Err(Refusal::Outside)),
            (&narrow, "custom /plans", Err(Refusal::Outside)),
            (&narrow, "cluster_role *", Err(Refusal::Outside)),
            (&narrow, "cluster_role /admin", Err(Refusal::Outside)),
            (&whole, "cluster_role /admin", Ok(())),
            (&whole, "custom /plans", Ok(())),
            (&whole, "namespace /keel-access", Err(Refusal::CreateOwn)),
            (&whole, "cluster_role /keel-access", Ok(())),
            (&hiding, "namespace /new", Ok(())),
            (&hiding, "namespace /bank", Err(Refusal::LeftOut)),
            (&hiding, "config_map bank", Err(Refusal::LeftOut)),
        ] {
            assert_eq!(creates(gate, text), expected, "{text}");
        }
        let allowing = |access: &str| choosing(access, &["shop"], "except", &["bank"]);
        let (seen, blind) = (
            allowing("full"),
            choosing("full", &["shop"], "only", &["blog"]),
        );
        for (gate, text, expected) in [
            (&allowing("view"), "secret shop", Refusal::CreateViewOnly),
            (&allowing("work"), "secret shop", Refusal::CreateFull),
            (&whole, "secret shop", Refusal::SecretsOff),
            (&whole, "secret *", Refusal::SecretsOff),
            (&seen, "secret bank", Refusal::Outside),
            (&hiding, "secret bank", Refusal::LeftOut),
            (&blind, "secret *", Refusal::NothingRead),
        ] {
            assert_eq!(creates(gate, text), Err(expected), "{text}");
        }
        assert_eq!(creates(&seen, "secret *"), Ok(()));
        assert_eq!(creates(&seen, "secret shop"), Ok(()));
        for gate in [&view, &work, &narrow, &whole, &hiding] {
            for (text, expected) in [
                ("secret keel-access", Refusal::CreateOwn),
                ("unknown *", Refusal::CreateUnknown),
                ("config_map keel-access", Refusal::CreateOwn),
                ("custom keel-access", Refusal::CreateOwn),
            ] {
                assert_eq!(creates(gate, text), Err(expected), "{text}");
            }
        }
        let unread = Gate::of(cluster::sample("root"));
        assert!(matches!(
            creates(&unread, "config_map shop"),
            Err(Refusal::Silent(_))
        ));
    }

    #[test]
    fn an_object_outside_the_given_namespaces_is_not_seen() {
        let sees = |gate: &Gate, text: &str| {
            gate.sees(&ObjectAddress::parse(&format!("{HOME}/{text}")).expect("an address"))
        };
        let narrow = gate("view", &["shop"]);
        for (text, expected) in [
            ("config_map/shop/settings", Ok(())),
            ("config_map/bank/settings", Err(Refusal::Outside)),
            ("cluster_role//admin", Err(Refusal::Outside)),
            ("clusterbackups.example.com//all", Err(Refusal::Outside)),
            ("storage_class//fast", Ok(())),
            ("priority_class//urgent", Ok(())),
            ("volume//disk-1", Err(Refusal::Outside)),
            ("mutating_webhook//inject", Err(Refusal::Outside)),
            ("validating_admission_policy//tags", Err(Refusal::Outside)),
            (
                "cluster_trigger_authentication//queue",
                Err(Refusal::Outside),
            ),
        ] {
            assert_eq!(sees(&narrow, text), expected, "{text}");
            assert_eq!(sees(&gate("work", &["shop"]), text), Ok(()), "{text}");
        }
    }

    #[test]
    fn an_object_of_every_kind_is_closed_in_a_namespace_that_is_left_out() {
        let sees = |gate: &Gate, text: &str| {
            let address = ObjectAddress::parse(&format!("{HOME}/{text}")).expect("an address");
            if address.kind.is_secret() {
                gate.sees_secret(&address)
            } else {
                gate.sees(&address)
            }
        };
        let kinds = catalog::KINDS.iter().filter(|entry| entry.namespaced);
        let mut kinds: Vec<&str> = kinds.map(|entry| entry.id).collect();
        kinds.push("backups.example.com");
        for access in ["view", "work", "full"] {
            for gate in [
                choosing(access, &["bank", "shop"], "only", &["shop"]),
                choosing(access, &["bank", "shop"], "except", &["bank"]),
            ] {
                for kind in &kinds {
                    let own = sees(&gate, &format!("{kind}/shop/one"));
                    assert_eq!(own, Ok(()), "{kind}");
                    let left_out = sees(&gate, &format!("{kind}/bank/one"));
                    assert_eq!(left_out, Err(Refusal::LeftOut), "{kind}");
                }
                assert_eq!(sees(&gate, "namespace//shop"), Ok(()));
                assert_eq!(sees(&gate, "namespace//bank"), Err(Refusal::LeftOut));
                assert_eq!(sees(&gate, "storage_class//fast"), Ok(()));
            }
        }
        let narrow = choosing("view", &["shop"], "only", &["blog"]);
        let outside = sees(&narrow, "config_map/blog/one");
        assert_eq!(outside, Err(Refusal::Outside));
    }

    #[test]
    fn a_list_reads_only_what_is_chosen_and_says_when_nothing_is_left() {
        let (none, maps) = (BTreeSet::new(), kind("config_map"));
        let only = choosing("view", &[], "only", &["blog", "shop"]);
        let except = choosing("view", &[], "except", &["bank"]);
        let hidden = Scope::Except(named(&["bank"]));
        let shop = Scope::Named(named(&["shop"]));
        for (gate, asked, expected) in [
            (&only, &["bank", "shop"][..], Ok(shop.clone())),
            (&only, &[], Ok(Scope::Named(named(&["blog", "shop"])))),
            (&only, &["bank"], Err(Refusal::LeftOut)),
            (&except, &[], Ok(hidden.clone())),
            (&except, &["bank", "shop"], Ok(shop)),
            (&except, &["bank"], Err(Refusal::LeftOut)),
        ] {
            assert_eq!(gate.list(maps, &named(asked)), expected, "{asked:?}");
        }
        assert_eq!(except.secrets(), Ok(hidden.clone()));
        assert_eq!(except.list(kind("namespace"), &none), Ok(hidden));
        assert_eq!(except.list(kind("node"), &none), Ok(Scope::All));

        let apart = choosing("view", &["shop"], "only", &["blog"]);
        for id in ["config_map", "secret", "namespace"] {
            let read = apart.list(kind(id), &none);
            assert_eq!(read, Err(Refusal::NothingRead), "{id}");
        }
        assert_eq!(apart.readable(), Err(Refusal::NothingRead));
        assert_eq!(apart.secrets(), Err(Refusal::NothingRead));
        assert_eq!(apart.permitted(), Ok(Scope::Named(named(&["shop"]))));
    }

    #[test]
    fn many_namespaces_are_read_as_the_whole_cluster_only_where_it_was_given() {
        let names =
            |count: usize| -> Vec<String> { (0..count).map(|place| format!("n{place}")).collect() };
        let over = PLACES_CAP + 1;
        for (given, count, is_whole) in
            [(0, PLACES_CAP, false), (0, over, true), (over, over, false)]
        {
            let (given, chosen) = (names(given), names(count));
            let given: Vec<&str> = given.iter().map(String::as_str).collect();
            let chosen: Vec<&str> = chosen.iter().map(String::as_str).collect();
            let gate = choosing("view", &given, "only", &chosen);
            let maps = kind("config_map");
            let wanted = gate.list(maps, &BTreeSet::new()).expect("a scope");
            assert_eq!(wanted, Scope::Named(named(&chosen)));
            let way = gate.way(maps, &wanted).expect("a way");
            assert_eq!(way == Scope::All, is_whole, "{count}");
            assert!(is_whole || way == wanted, "{count}");
        }
    }

    #[test]
    fn every_refusal_comes_with_its_own_words() {
        let own = Gate::of(cluster::Model {
            own_account: true,
            ..cluster::sample("view")
        });
        let given = gate("view", &[]);
        let missing = Error::NotFound {
            text: String::new(),
        };
        let words = |refusal: Refusal| refusal.words(&Keys, "en");
        for (refusal, reason, params) in [
            (own.refusal(&forbidden("configmaps")), "outdated", json!({})),
            (
                given.refusal(&forbidden("ingresses.networking.k8s.io")),
                "foreign",
                json!({ "verb": "list", "resource": "ingresses", "group": "networking.k8s.io" }),
            ),
            (
                given.refusal(&forbidden("configmaps")),
                "foreign",
                json!({ "verb": "list", "resource": "configmaps", "group": "\"\"" }),
            ),
            (Refusal::Outside, "outside", json!({})),
            (Refusal::LeftOut, "left_out", json!({})),
            (Refusal::NothingRead, "nothing_read", json!({})),
            (Refusal::SecretsOff, "secrets_off", json!({})),
            (Refusal::TerminalOff, "terminal_off", json!({})),
            (Refusal::TerminalOwn, "terminal_own", json!({})),
            (Refusal::CreateViewOnly, "create_view_only", json!({})),
            (Refusal::CreateFull, "create_full", json!({})),
            (Refusal::CreateUnknown, "create_unknown", json!({})),
            (Refusal::CreateOwn, "create_own", json!({})),
            (Refusal::CreateUnseen, "create_unseen", json!({})),
            (own.refusal(&missing), "absent", json!({})),
            (
                own.refusal(&Error::Timeout { sent: true }),
                "silent",
                json!({ "reason": "kube.cluster.error.timeout {}" }),
            ),
        ] {
            assert_eq!(refusal.reason(), reason);
            assert_eq!(
                words(refusal),
                ["title", "text"].map(|part| format!("{REFUSAL}.{reason}.{part} {params}"))
            );
        }
        assert_eq!(
            words(Refusal::Kind),
            [
                format!("{REFUSAL}.kind.title {{}}"),
                format!("{REASON_KIND} {{}}")
            ]
        );
    }

    #[test]
    fn a_silent_cluster_is_told_by_the_key_of_its_error_alone() {
        let standing = |state: &str, error: Option<&str>| {
            Gate::of(cluster::Model {
                state: state.to_owned(),
                error: error.map(str::to_owned),
                ..cluster::sample("view")
            })
            .silence()
        };
        let told = |key: &str| Some(Refusal::Silent(key.to_owned()));
        let refused = "kube.cluster.error.unauthorized: refused for someone";
        assert_eq!(standing("connected", Some(refused)), None);
        assert_eq!(
            standing("refused", Some(refused)),
            told("kube.cluster.error.unauthorized")
        );
        assert_eq!(standing("new", None), told(UNCHECKED));
    }

    #[test]
    fn a_refusal_that_becomes_an_error_keeps_its_key_and_the_missing_right() {
        let error = KeelError::from(gate("view", &[]).refusal(&forbidden("configmaps")));
        assert_eq!(error.key(), "kube.object.refusal.foreign.text");
        assert_eq!(error.params()["resource"], json!("configmaps"));
        let silent = KeelError::from(Refusal::Silent("kube.cluster.error.timeout".to_owned()));
        assert_eq!(silent.key(), "kube.cluster.error.timeout");
        for error in [error, silent] {
            assert_eq!(error.code(), ErrorCode::Unavailable);
        }
        for refusal in [
            Refusal::Outside,
            Refusal::LeftOut,
            Refusal::NothingRead,
            Refusal::TerminalOff,
            Refusal::TerminalOwn,
            Refusal::CreateFull,
        ] {
            assert_eq!(KeelError::from(refusal).code(), ErrorCode::Forbidden);
        }
        let closed = KeelError::from(Refusal::SecretsOff);
        assert_eq!(closed.code(), ErrorCode::Unavailable);
        let unfit = KeelError::from(Refusal::Kind);
        assert_eq!(
            (unfit.key(), unfit.code()),
            (REASON_KIND, ErrorCode::Validation)
        );
    }
}
