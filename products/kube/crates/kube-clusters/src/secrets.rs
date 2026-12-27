use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::{Client, Error, Namespace, ObjectKind, Secret as Held, Shape};

use crate::api::Clusters;
use crate::connect::{ERROR_CHANGED, record_now, record_refused, refuse_reader};
use crate::kinds::{OwnColumn, Section};
use crate::object_facts::{KEYS_CAP, KeyView, LabelView, ManagedView, PARTS_CAP};
use crate::object_list::{self, Reader};
use crate::object_page::{
    ClusterView, EVENTS_CAP, EventView, Offer, OwnerView, Part, Pick, REASON_UNREAD, RefusalView,
    Viewer,
};
use crate::object_place::{ERROR_ADDRESS, Gate, ObjectAddress, ObjectRow, ROW_CAP, Refusal};
use crate::probe;
use crate::snapshot::same;
use crate::workload_page::{LIMIT, label, opened, within};

pub(crate) const GET: &str = "kube.secret.get";
const REVEAL: &str = "kube.secret.reveal";
const READ: &str = "kube.secret.read";
const ERROR_GONE: &str = "kube.object.error.gone";
const ERROR_KEY: &str = "kube.secret.error.key";
const ERROR_OWN: &str = "kube.secret.error.own";
const ERROR_LARGE: &str = "kube.secret.error.too_large";
const ERROR_REPLACED: &str = "kube.secret.error.replaced";
const ERROR_UNRECORDED: &str = "kube.secret.error.unrecorded";
const KEY_MAX: usize = 253;
const VALUE_MAX: usize = 256 << 10;

static KIND: ObjectKind = ObjectKind::new("", "v1", "secrets", "Secret", true);

pub(crate) static SECTION: Section = Section {
    function: "kube.secret.list",
    path: "kube/resources/config/secrets",
    order: 20,
    kinds: &["secret"],
    columns: &[
        OwnColumn {
            key: "type",
            from: "Type",
            other: None,
            shape: Shape::Text,
            standing: None,
            is_placed: false,
            is_beside: false,
        },
        OwnColumn {
            key: "keys",
            from: "Data",
            other: None,
            shape: Shape::Number,
            standing: None,
            is_placed: false,
            is_beside: false,
        },
    ],
    own: None,
};

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeSecret",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    object: String,
    cluster: ClusterView,
    kind: String,
    name: String,
    namespace: Option<String>,
    r#type: Option<String>,
    immutable: bool,
    created_at: Option<DateTime<Utc>>,
    refusal: Option<RefusalView>,
    managed: Option<ManagedView>,
    owner: Option<OwnerView>,
    keys: Vec<KeyView>,
    labels: Vec<LabelView>,
    events: Vec<EventView>,
    denied: Vec<Part>,
    unread: Vec<Part>,
    actions: Actions,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeSecretActions")]
struct Actions {
    reveal: Offer,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeSecretKeyPick")]
struct KeyPick {
    #[schemars(length(min = 1, max = ROW_CAP))]
    id: String,
    #[schemars(length(min = 1, max = KEY_MAX))]
    key: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeSecretValue")]
struct Revealed {
    key: String,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    value: Option<String>,
    binary: bool,
    bytes: usize,
}

pub(crate) fn register(r: &mut Registrar, reader: &Reader) {
    r.function(object_list::listed(&SECTION, reader.clone(), READ, GET))
        .menu(MenuNode::new(SECTION.path, SECTION.function).order(SECTION.order))
        .function(get())
        .function(reveal())
        .permission(REVEAL, &[]);
}

pub(crate) fn are_seen_by<P>(call: &Call<P>) -> Result<bool> {
    Ok(Viewer::of(call)?.stop(GET, READ).is_none())
}

fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move { page(&call).await })
}

fn reveal() -> FunctionDef {
    function::<KeyPick, Revealed>(REVEAL)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, REVEAL)
        .key("id")
        .unowned()
        .handler(|call: Call<KeyPick>| async move { revealed(&call).await })
}

async fn page(call: &Call<Pick>) -> Result<Shown> {
    let params = call.params();
    let address = ObjectAddress::parse(&params.id)?;
    let until = Instant::now() + LIMIT;
    let (gate, read) = match Gate::secret(call.db(), &address, params.cluster).await? {
        Ok(gate) => {
            let read = held(call, &gate, &address, until).await?;
            (gate, read)
        }
        Err(refusal) => (Gate::read(call.db(), address.cluster).await?, Err(refusal)),
    };
    let (client, secret) = match read {
        Ok(read) => read,
        Err(refusal) => {
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            return Ok(Shown {
                refusal: Some(RefusalView::of(&refusal, texts.as_ref(), lang)),
                ..Shown::new(&address, &gate)
            });
        }
    };
    let mut shown = Shown::read(&address, &gate, &secret, &Viewer::of(call)?);
    let (uid, owner) = (secret.uid.clone(), secret.owner.clone());
    drop(secret);
    shown.hear(&client, &address, &uid, until).await;
    if let Some(owner) = owner {
        shown.owner = Some(OwnerView::of(call.db(), &address, &owner).await?);
    }
    Ok(shown)
}

async fn revealed(call: &Call<KeyPick>) -> Result<Revealed> {
    refuse_reader(call, REVEAL)?;
    let KeyPick { id, key } = call.params();
    let ObjectRow { address, uid } = ObjectRow::parse(id)?;
    if !is_key(key) {
        return Err(KeelError::validation(ERROR_KEY).field("key"));
    }
    if address.is_secret_of_keel() {
        let gate = Gate::read(call.db(), address.cluster).await?;
        let refused = KeelError::forbidden(ERROR_OWN);
        let named = json!({
            "cluster": gate.row().name,
            "clusterId": gate.row().id,
            "namespace": address.namespace.as_ref().map(Namespace::as_str),
            "name": address.name.as_str(),
            "key": key,
        });
        record_refused(call, REVEAL, &address.to_string(), named, &refused);
        return Err(refused);
    }
    let gate = Gate::secret(call.db(), &address, None).await??;
    let (_, secret) = held(call, &gate, &address, Instant::now() + LIMIT)
        .await?
        .map_err(|refusal| match refusal {
            Refusal::Absent => KeelError::not_found(ERROR_GONE),
            refusal => refusal.into(),
        })?;
    if secret.uid != uid {
        return Err(KeelError::conflict(ERROR_REPLACED));
    }
    let value = secret
        .data
        .get(key)
        .ok_or_else(|| KeelError::not_found(ERROR_KEY))?
        .expose();
    let text = readable(value);
    if text.is_some_and(|text| text.len() > VALUE_MAX) {
        return Err(KeelError::conflict(ERROR_LARGE).param("limit", VALUE_MAX >> 10));
    }
    let now = Gate::secret(call.db(), &address, None).await??;
    if !same(gate.row(), now.row()) {
        return Err(KeelError::conflict(ERROR_CHANGED));
    }
    let named = json!({
        "cluster": gate.row().name,
        "clusterId": gate.row().id,
        "namespace": secret.namespace,
        "name": secret.name,
        "key": key,
    });
    record_now(call, REVEAL, &address.to_string(), named)
        .await
        .map_err(|error| KeelError::unavailable(ERROR_UNRECORDED).source(error))?;
    Ok(Revealed {
        key: key.clone(),
        value: text.map(str::to_owned),
        binary: text.is_none(),
        bytes: value.len(),
    })
}

async fn held<P>(
    call: &Call<P>,
    gate: &Gate,
    address: &ObjectAddress,
    until: Instant,
) -> Result<Result<(Client, Held), Refusal>> {
    let Some(namespace) = &address.namespace else {
        return Ok(Err(Refusal::Outside));
    };
    let cluster = gate.row().id.as_str();
    let clusters = call.require::<dyn Clusters>()?;
    let client = match opened(clusters.as_ref(), call.db(), cluster, until).await? {
        Ok(client) => client,
        Err(key) => return Ok(Err(Refusal::Silent(key))),
    };
    let read = within(until, client.secret(namespace, &address.name)).await;
    Ok(match read {
        Ok(secret) => Ok((client, secret)),
        Err(error) => {
            tracing::warn!(
                cluster,
                reason = probe::reason(&error),
                "a secret of a cluster was not read"
            );
            Err(gate.refusal(&error))
        }
    })
}

fn is_key(text: &str) -> bool {
    (1..=KEY_MAX).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn readable(value: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(value).ok()?;
    let is_text = text
        .chars()
        .all(|sign| !sign.is_control() || matches!(sign, '\t' | '\n' | '\r'));
    is_text.then_some(text)
}

impl Shown {
    fn new(address: &ObjectAddress, gate: &Gate) -> Self {
        Self {
            id: address.to_string(),
            object: address.to_string(),
            cluster: ClusterView::of(gate.row()),
            kind: KIND.kind().to_owned(),
            name: label(address.name.as_str()),
            namespace: address.namespace.as_ref().map(ToString::to_string),
            r#type: None,
            immutable: false,
            created_at: None,
            refusal: None,
            managed: None,
            owner: None,
            keys: Vec::new(),
            labels: Vec::new(),
            events: Vec::new(),
            denied: Vec::new(),
            unread: Vec::new(),
            actions: Actions {
                reveal: Offer::unless(Some(REASON_UNREAD)),
            },
        }
    }

    fn read(address: &ObjectAddress, gate: &Gate, secret: &Held, viewer: &Viewer<'_>) -> Self {
        let row = ObjectRow::parse(&format!("{address}/{}", secret.uid)).ok();
        let mut reveal = Offer::unless(if address.is_secret_of_keel() {
            Some(ERROR_OWN)
        } else {
            viewer.stop_change(REVEAL, REVEAL)
        });
        if row.is_none() {
            reveal.close(ERROR_ADDRESS);
        }
        Self {
            id: row.map_or_else(|| address.to_string(), |row| row.to_string()),
            r#type: Some(label(&secret.kind)).filter(|kind| !kind.is_empty()),
            immutable: secret.immutable,
            created_at: secret.created_at,
            managed: secret.marked.as_ref().map(ManagedView::of),
            keys: secret
                .data
                .iter()
                .take(KEYS_CAP)
                .map(|(name, value)| {
                    let value = value.expose();
                    KeyView::new(name, value.len(), readable(value).is_none())
                })
                .collect(),
            labels: secret
                .labels
                .iter()
                .take(PARTS_CAP)
                .map(|(name, value)| LabelView::new(name, value))
                .collect(),
            actions: Actions { reveal },
            ..Self::new(address, gate)
        }
    }

    async fn hear(&mut self, client: &Client, address: &ObjectAddress, uid: &str, until: Instant) {
        let uid = Some(uid).filter(|uid| !uid.is_empty());
        let asked = client.object_events(&KIND, address.namespace.as_ref(), &address.name, uid);
        match within(until, asked).await {
            Ok(events) => {
                self.events = events.iter().take(EVENTS_CAP).map(EventView::of).collect();
            }
            Err(error) if matches!(error.cause(), Error::Forbidden { .. }) => {
                self.denied.push(Part::Events);
            }
            Err(error) => {
                tracing::warn!(
                    cluster = %address.cluster,
                    reason = probe::reason(&error),
                    "the events of a secret were not read"
                );
                self.unread.push(Part::Events);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_what_a_secret_may_hold_and_nothing_else() {
        let long = "k".repeat(KEY_MAX);
        for key in [
            "password",
            "tls.crt",
            ".dockerconfigjson",
            "A_b-1",
            long.as_str(),
        ] {
            assert!(is_key(key), "{key}");
        }
        let longer = "k".repeat(KEY_MAX + 1);
        for key in ["", "a/b", "a b", "a\n", "ключ", longer.as_str()] {
            assert!(!is_key(key), "{key:?}");
        }
    }

    #[test]
    fn a_value_is_text_only_when_a_person_can_read_all_of_it() {
        for text in ["", "hunter2", "one\r\n\ttwo\n", "пароль"] {
            assert_eq!(readable(text.as_bytes()), Some(text));
        }
        for bytes in [&b"\xff\xfe"[..], b"a\0b", b"\x1b[31m"] {
            assert_eq!(readable(bytes), None, "{bytes:?}");
        }
    }
}
