use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::sdk::tokio::task;
use keel::sdk::tokio::time::{Instant, timeout};
use keel_kube_client::yaml::{self, BRACKETS_CAP, DEPTH_CAP, Defect, Flaw, VALUES_CAP};
use keel_kube_client::{Client, Error, Kind as WorkloadKind, Object, catalog, owners};
use sha2::{Digest as _, Sha256};

use crate::access::{is_withheld, withheld};
use crate::api::Clusters;
use crate::assigned;
use crate::object_risks::{self, Risk};
use crate::workload_actions::{self, AGAIN, ANSWER, READ_ONLY, closed};
use crate::workload_diff::{self, Change};
use crate::workload_page::{ERROR_GONE, LIMIT, Place, fault, label, opened, within};
use crate::workload_refusal;

pub(crate) const APPLY: &str = "kube.workload.yaml.apply";
pub(crate) const EDIT: &str = "kube.workload.edit";
pub(crate) const VERSION_MAX: usize = 64;
pub(crate) const TEXT_MAX: usize = yaml::TEXT_CAP;
pub(crate) const TEXT: &str = "text";
pub(crate) const ERROR_CHANGED: &str = "kube.workload.error.yaml_changed";
const GET: &str = "kube.workload.yaml";
const CHECK: &str = "kube.workload.yaml.check";
const ERROR_KEPT: &str = "kube.workload.error.yaml_kept";
const ERROR_LONG: &str = "kube.workload.error.yaml_long";
pub(crate) const ERROR_LOSSY: &str = "kube.workload.error.yaml_lossy";
pub(crate) const ERROR_OTHER: &str = "kube.workload.error.yaml_other";
const ERROR_UNCHECKED: &str = "kube.workload.error.yaml_unchecked";
const ERROR_UNREAD: &str = "kube.workload.error.yaml_unread";
pub(crate) const ERROR_UNREAD_AGAIN: &str = "kube.workload.error.yaml_unread_again";
const CHANGES_CAP: usize = 200;
const PATHS_CAP: usize = 50;
const MANAGERS_CAP: usize = 50;
const SIZE_SHOWN: usize = TEXT_MAX >> 10;
pub(crate) const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
const LAST_APPLIED_AT: &str =
    "/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration";
pub(crate) const LAST_APPLIED_SHOWN: &str =
    "metadata.annotations[kubectl.kubernetes.io/last-applied-configuration]";
const KEPT: [(&str, &str); 4] = [
    ("/status", "status"),
    ("/metadata/managedFields", "metadata.managedFields"),
    ("/metadata/resourceVersion", "metadata.resourceVersion"),
    ("/metadata/generation", "metadata.generation"),
];
const SAME: [(&str, &str); 5] = [
    ("/apiVersion", "apiVersion"),
    ("/kind", "kind"),
    ("/metadata/namespace", "metadata.namespace"),
    ("/metadata/name", "metadata.name"),
    ("/metadata/uid", "metadata.uid"),
];
const COUNTED: [&str; 2] = ["generation", "resourceVersion"];
const KEYED: [&str; 2] = ["data", "binaryData"];

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct WorkloadYamlPick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct WorkloadYamlCheck {
    id: Id,
    #[schemars(length(min = 1, max = VERSION_MAX))]
    version: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "maxLength" = TEXT_MAX))]
    text: Secret,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadYaml",
    rename_all = "camelCase"
)]
pub(crate) struct Shown {
    text: String,
    version: String,
    managers: Vec<WriterView>,
    not_shown: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadYamlWriter",
    rename_all = "camelCase"
)]
struct WriterView {
    name: String,
    subresource: Option<String>,
    at: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadYamlChecked",
    rename_all = "camelCase"
)]
pub(crate) struct Checked {
    unchanged: bool,
    before: String,
    after: String,
    changes: Vec<Change>,
    changes_total: usize,
    pods: Option<Replaced>,
    risks: Vec<Risk>,
    checked_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadYamlWay",
    rename_all = "snake_case"
)]
enum Way {
    Rolling,
    Together,
    OnDelete,
    Paused,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadYamlPods",
    rename_all = "camelCase"
)]
struct Replaced {
    count: Option<i64>,
    way: Way,
    max_unavailable: Option<String>,
    max_surge: Option<String>,
    partition: Option<i64>,
}

#[async_trait]
pub(crate) trait Target: Send + Sync {
    fn cluster(&self) -> &str;

    async fn live(&self, client: &Client) -> Result<Object, Error>;

    async fn holds(&self, db: &Db) -> Result<bool>;

    fn withheld(&self) -> Option<KeelError>;
}

#[async_trait]
impl Target for Place {
    fn cluster(&self) -> &str {
        self.cluster.id.as_str()
    }

    async fn live(&self, client: &Client) -> Result<Object, Error> {
        client.get(self.kind, &self.namespace, &self.name).await
    }

    async fn holds(&self, db: &Db) -> Result<bool> {
        self.stands(db).await
    }

    fn withheld(&self) -> Option<KeelError> {
        let own = self.cluster.own_account;
        own.then(|| closed(self, withheld(&self.cluster)))
    }
}

pub(crate) struct Edit {
    pub version: String,
    pub text: Secret,
}

pub(crate) struct Draft(Value);

impl Edit {
    pub(crate) async fn read(&self) -> Result<Draft> {
        let text = self.text.clone();
        let value = aside(move || yaml::read(text.expose()).map_err(flawed)).await?;
        for (pointer, path) in KEPT {
            if value.pointer(pointer).is_some() {
                return Err(misplaced(ERROR_KEPT, path));
            }
        }
        Ok(Draft(value))
    }
}

impl Draft {
    pub(crate) fn over(&self, live: &Object, version: &str) -> Result<Object> {
        if fingerprint(live) != version {
            return Err(KeelError::conflict(ERROR_CHANGED));
        }
        let mut value = self.0.clone();
        for (pointer, path) in SAME {
            if value.pointer(pointer) != live.value().pointer(pointer) {
                return Err(misplaced(ERROR_OTHER, path));
            }
        }
        let metadata = value
            .get_mut("metadata")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| misplaced(ERROR_OTHER, "metadata"))?;
        for key in COUNTED {
            if let Some(counted) = live.value()["metadata"].get(key) {
                metadata.insert(key.to_owned(), counted.clone());
            }
        }
        if let Some(hidden) = live.value().pointer(LAST_APPLIED_AT) {
            let annotations = metadata.entry("annotations").or_insert(Value::Null);
            if annotations.is_null() {
                *annotations = Value::Object(Map::new());
            }
            if let Some(annotations) = annotations.as_object_mut()
                && !annotations.contains_key(LAST_APPLIED)
            {
                annotations.insert(LAST_APPLIED.to_owned(), hidden.clone());
            }
        }
        assigned::restore(live.value(), &mut value);
        Object::of(live.kind(), value).map_err(|_| misplaced(ERROR_OTHER, "metadata"))
    }
}

pub(crate) struct Pen<'p> {
    pub client: &'p Client,
    pub db: &'p Db,
    pub place: &'p dyn Target,
    pub draft: &'p Draft,
    pub version: &'p str,
    pub dry: bool,
}

pub(crate) struct Answered {
    live: Object,
    taken: Value,
}

pub(crate) enum Miss {
    Refused(KeelError),
    Unread(Error),
    Cluster(Error),
}

impl Pen<'_> {
    pub(crate) async fn put(&self, live: Object, sent: Object) -> Result<Answered, Miss> {
        let (mut live, mut sent) = (live, sent);
        let mut answer = self.once(&sent).await;
        if matches!(answer, Err(Error::Conflict { .. })) {
            live = within(Instant::now() + LIMIT, self.place.live(self.client))
                .await
                .map_err(Miss::Unread)?;
            sent = self
                .draft
                .over(&live, self.version)
                .map_err(Miss::Refused)?;
            if !self.place.holds(self.db).await.map_err(Miss::Refused)? {
                let changed = KeelError::conflict(workload_actions::ERROR_CHANGED);
                return Err(Miss::Refused(changed));
            }
            answer = self.once(&sent).await;
        }
        match answer {
            Ok(taken) => {
                let mut taken = taken.into_value();
                assigned::leave_out(sent.value(), &mut taken);
                Ok(Answered { live, taken })
            }
            Err(error) => {
                let refusal = self
                    .place
                    .withheld()
                    .filter(|_| is_withheld(&error))
                    .or_else(|| workload_refusal::refused(&error, &without_keys(sent.value())));
                Err(refusal.map_or(Miss::Cluster(error), Miss::Refused))
            }
        }
    }

    async fn once(&self, sent: &Object) -> Result<Object, Error> {
        let asked = async {
            if self.dry {
                self.client.dry_run(sent).await
            } else {
                self.client.apply(sent).await
            }
        };
        timeout(ANSWER, asked)
            .await
            .unwrap_or(Err(Error::Timeout { sent: true }))
    }
}

pub(crate) fn without_keys(sent: &Value) -> Value {
    let mut value = sent.clone();
    for part in KEYED {
        if let Some(Value::Object(fields)) = value.get(part) {
            value[part] = Value::Array(fields.values().cloned().collect());
        }
    }
    value
}

impl Miss {
    pub(crate) fn told(
        self,
        words: impl Fn(&str) -> String,
        otherwise: impl FnOnce(&Error) -> KeelError,
    ) -> KeelError {
        match self {
            Self::Refused(refusal) => refusal,
            Self::Unread(error) => missed(&error, |key| {
                KeelError::unavailable(ERROR_UNREAD_AGAIN).param("reason", words(key))
            }),
            Self::Cluster(error) => otherwise(&error),
        }
    }
}

pub(crate) fn get() -> FunctionDef {
    function::<WorkloadYamlPick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, EDIT)
        .key("id")
        .unowned()
        .handler(|call: Call<WorkloadYamlPick>| async move {
            let place = Place::read(call.db(), &call.params().id).await?;
            place.readable().map_err(|key| closed(&place, key))?;
            shown(&call, &place).await
        })
}

pub(crate) async fn shown<P>(call: &Call<P>, place: &dyn Target) -> Result<Shown> {
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.clone();
    let unread = |key: &str| {
        KeelError::unavailable(ERROR_UNREAD).param("reason", words(texts.as_ref(), &lang, key))
    };
    let until = Instant::now() + LIMIT;
    let clusters = call.require::<dyn Clusters>()?;
    let client = opened(clusters.as_ref(), call.db(), place.cluster(), until)
        .await?
        .map_err(|key| unread(&key))?;
    let live = within(until, place.live(&client))
        .await
        .map_err(|error| missed(&error, unread))?;
    let version = fingerprint(&live);
    let managers = owners(&live, "")
        .into_iter()
        .take(MANAGERS_CAP)
        .map(|manager| WriterView {
            name: label(&manager.name),
            subresource: manager.subresource.as_deref().map(label),
            at: manager.at,
        })
        .collect();
    let mut value = live.into_value();
    let mut not_shown: Vec<String> = KEPT.iter().map(|(_, path)| (*path).to_owned()).collect();
    strip(&mut value);
    if hide(&mut value) {
        not_shown.push(LAST_APPLIED_SHOWN.to_owned());
    }
    Ok(Shown {
        text: aside(move || written(&value)).await?,
        version,
        managers,
        not_shown,
    })
}

pub(crate) fn check() -> FunctionDef {
    function::<WorkloadYamlCheck, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, EDIT)
        .key("id")
        .unowned()
        .handler(|call: Call<WorkloadYamlCheck>| async move {
            let params = call.params();
            let place = Place::read(call.db(), &params.id).await?;
            if !call.principal().scope.admits_write() {
                return Err(KeelError::forbidden(READ_ONLY).param("function", CHECK));
            }
            place.operable().map_err(|key| closed(&place, key))?;
            let edit = Edit {
                version: params.version.clone(),
                text: params.text.clone(),
            };
            let (client, mut checked) = checked(&call, &place, &edit, Some(place.kind)).await?;
            if let Some(pods) = &mut checked.pods {
                pods.count = wanted(&client, &place)
                    .await
                    .map(|wanted| (wanted - pods.partition.unwrap_or_default()).max(0));
            }
            Ok(checked)
        })
}

pub(crate) async fn checked<P>(
    call: &Call<P>,
    place: &dyn Target,
    edit: &Edit,
    workload: Option<WorkloadKind>,
) -> Result<(Client, Checked)> {
    let draft = edit.read().await?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.clone();
    let words = |key: &str| words(texts.as_ref(), &lang, key);
    let unchecked = |key: &str| KeelError::unavailable(ERROR_UNCHECKED).param("reason", words(key));
    let until = Instant::now() + LIMIT;
    let clusters = call.require::<dyn Clusters>()?;
    let client = opened(clusters.as_ref(), call.db(), place.cluster(), until)
        .await?
        .map_err(|key| unchecked(&key))?;
    let live = within(until, place.live(&client))
        .await
        .map_err(|error| missed(&error, unchecked))?;
    let object = draft.over(&live, &edit.version)?;
    if !place.holds(call.db()).await? {
        return Err(KeelError::conflict(workload_actions::ERROR_CHANGED));
    }
    let risks = risks(&live, &object).into_iter().collect();
    let pen = Pen {
        client: &client,
        db: call.db(),
        place,
        draft: &draft,
        version: &edit.version,
        dry: true,
    };
    let answered = pen
        .put(live, object)
        .await
        .map_err(|miss| miss.told(words, |error| missed(error, unchecked)))?;
    let compared = aside(move || compared(workload, answered)).await?;
    let checked = Checked {
        unchanged: compared.total == 0,
        before: compared.before,
        after: compared.after,
        changes: compared.changes,
        changes_total: compared.total,
        pods: compared.pods,
        risks,
        checked_at: call.require::<dyn Clock>()?.now(),
    };
    Ok((client, checked))
}

pub(crate) fn changed(live: &Object, sent: &Object) -> (Vec<String>, usize) {
    let changes = workload_diff::between(live.value(), sent.value(), None, PATHS_CAP);
    let paths = changes
        .found
        .into_iter()
        .map(|change| change.path)
        .collect();
    (paths, changes.total)
}

pub(crate) fn risks(live: &Object, sent: &Object) -> BTreeSet<Risk> {
    let kind = live.kind();
    let entry = catalog::by_kind(kind.group(), kind.kind());
    object_risks::added(kind.group(), entry, live.value(), sent.value())
}

struct Compared {
    before: String,
    after: String,
    changes: Vec<Change>,
    total: usize,
    pods: Option<Replaced>,
}

fn compared(workload: Option<WorkloadKind>, answered: Answered) -> Result<Compared> {
    let Answered { live, taken } = answered;
    let (mut before, mut after) = (live.value().clone(), taken);
    let same = before.pointer(LAST_APPLIED_AT) == after.pointer(LAST_APPLIED_AT);
    for value in [&mut before, &mut after] {
        strip(value);
        if same {
            hide(value);
        }
    }
    let changes = workload_diff::between(&before, &after, Some(&live), CHANGES_CAP);
    Ok(Compared {
        before: written(&before)?,
        after: written(&after)?,
        changes: changes.found,
        total: changes.total,
        pods: workload.and_then(|kind| replaced(kind, &before, &after)),
    })
}

pub(crate) async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    task::spawn_blocking(work)
        .await
        .map_err(|error| KeelError::internal("keel.error.internal").source(error))?
}

fn fingerprint(object: &Object) -> String {
    let mut value = object.value().clone();
    strip(&mut value);
    value.sort_all_objects();
    Sha256::digest(value.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn strip(value: &mut Value) {
    if let Some(metadata) = value.get_mut("metadata").and_then(Value::as_object_mut) {
        for key in COUNTED {
            metadata.shift_remove(key);
        }
    }
}

fn hide(value: &mut Value) -> bool {
    let Some(metadata) = value.get_mut("metadata").and_then(Value::as_object_mut) else {
        return false;
    };
    let Some(annotations) = metadata
        .get_mut("annotations")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let hidden = annotations.shift_remove(LAST_APPLIED).is_some();
    if hidden && annotations.is_empty() {
        metadata.shift_remove("annotations");
    }
    hidden
}

async fn wanted(client: &Client, place: &Place) -> Option<i64> {
    let asked = client.workload(place.kind, &place.namespace, &place.name);
    match within(Instant::now() + AGAIN, asked).await {
        Ok(live) => Some(live.wanted.into()),
        Err(error) => {
            tracing::warn!(workload = place.row.id, error = %error, "the pods of a workload were not counted");
            None
        }
    }
}

fn replaced(kind: WorkloadKind, before: &Value, after: &Value) -> Option<Replaced> {
    let strategy = match kind {
        WorkloadKind::Deployment => "/spec/strategy",
        WorkloadKind::StatefulSet | WorkloadKind::DaemonSet => "/spec/updateStrategy",
        WorkloadKind::Job | WorkloadKind::CronJob => return None,
    };
    let template = "/spec/template";
    if before.pointer(template) == after.pointer(template) {
        return None;
    }
    let strategy = after.pointer(strategy).unwrap_or(&Value::Null);
    let rolling = &strategy["rollingUpdate"];
    let paused = after.pointer("/spec/paused") == Some(&Value::Bool(true));
    let way = match strategy["type"].as_str() {
        _ if paused && kind == WorkloadKind::Deployment => Way::Paused,
        Some("Recreate") => Way::Together,
        Some("OnDelete") => Way::OnDelete,
        _ => Way::Rolling,
    };
    let amount = |key: &str| match &rolling[key] {
        Value::String(text) if way == Way::Rolling => Some(label(text)),
        Value::Number(number) if way == Way::Rolling => Some(number.to_string()),
        _ => None,
    };
    let alone = (kind == WorkloadKind::StatefulSet && way == Way::Rolling).then(|| "1".to_owned());
    Some(Replaced {
        count: None,
        way,
        max_unavailable: amount("maxUnavailable").or(alone),
        max_surge: amount("maxSurge"),
        partition: rolling["partition"]
            .as_i64()
            .filter(|partition| *partition > 0 && way == Way::Rolling),
    })
}

pub(crate) fn written(value: &Value) -> Result<String> {
    yaml::write(value).map_err(|defect| match defect {
        Defect::TooLarge => KeelError::conflict(ERROR_LONG).param("limit", SIZE_SHOWN),
        _ => KeelError::conflict(ERROR_LOSSY),
    })
}

fn words(texts: &dyn Texts, lang: &str, key: &str) -> String {
    texts
        .text(lang, key, &json!({}))
        .unwrap_or_else(|| key.to_owned())
}

fn missed(error: &Error, because: impl Fn(&str) -> KeelError) -> KeelError {
    match error.cause() {
        Error::NotFound { .. } => KeelError::not_found(ERROR_GONE),
        Error::Closed => KeelError::forbidden(fault(error)),
        _ => because(&fault(error)),
    }
}

fn misplaced(key: &str, path: &str) -> KeelError {
    KeelError::validation(key).field(TEXT).param("path", path)
}

pub(crate) fn flawed(flaw: Flaw) -> KeelError {
    let (key, limit) = match flaw.defect {
        Defect::TooLarge => (ERROR_LONG, Some(SIZE_SHOWN)),
        Defect::Unfolds => ("kube.workload.error.yaml_links", None),
        Defect::Unreadable => ("kube.workload.error.yaml_syntax", None),
        Defect::Twice => ("kube.workload.error.yaml_twice", None),
        Defect::Key => ("kube.workload.error.yaml_key", None),
        Defect::Number => ("kube.workload.error.yaml_number", None),
        Defect::Documents => ("kube.workload.error.yaml_documents", None),
        Defect::Deep => ("kube.workload.error.yaml_deep", Some(DEPTH_CAP)),
        Defect::Many => ("kube.workload.error.yaml_many", Some(VALUES_CAP)),
        Defect::Brackets => ("kube.workload.error.yaml_brackets", Some(BRACKETS_CAP)),
        Defect::Shape => ("kube.workload.error.yaml_shape", None),
    };
    let error = KeelError::validation(key)
        .field(TEXT)
        .param("line", flaw.line);
    match limit {
        Some(limit) => error.param("limit", limit),
        None => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> Object {
        Object::new(json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {
                "name": "checkout", "namespace": "shop", "uid": "u1", "resourceVersion": "41",
                "annotations": { LAST_APPLIED: "{}" },
            },
        }))
        .expect("an object")
    }

    fn text(change: impl Fn(&mut Value)) -> Draft {
        let mut value = live().into_value();
        strip(&mut value);
        hide(&mut value);
        change(&mut value);
        Draft(value)
    }

    fn seen() -> String {
        fingerprint(&live())
    }

    #[test]
    fn the_hidden_annotation_comes_back_unless_the_person_wrote_it() {
        let kept = |draft: Draft| {
            let object = draft.over(&live(), &seen()).expect("the same workload");
            object.value().pointer(LAST_APPLIED_AT).cloned()
        };
        assert_eq!(kept(text(|_| {})), Some(json!("{}")));
        let own = text(|value| value["metadata"]["annotations"] = json!({ LAST_APPLIED: "own" }));
        assert_eq!(kept(own), Some(json!("own")));
    }

    #[test]
    fn another_object_and_another_version_are_refused() {
        for (pointer, path) in SAME {
            let draft = text(|value| *value.pointer_mut(pointer).expect("a field") = json!("x"));
            let error = draft.over(&live(), &seen()).expect_err(path);
            assert_eq!(
                (error.key(), &error.params()["path"]),
                (ERROR_OTHER, &json!(path))
            );
        }
        let error = text(|_| {}).over(&live(), "40").expect_err("an old one");
        assert_eq!(error.key(), ERROR_CHANGED);
        assert_eq!(seen().len(), VERSION_MAX);
    }

    #[test]
    fn the_pods_are_replaced_the_way_the_workload_sets() {
        let spec = |strategy: Value, image: &str| {
            json!({ "spec": {
            "strategy": strategy, "updateStrategy": strategy, "template": { "image": image },
        } })
        };
        let way = |kind, strategy: Value| {
            replaced(kind, &spec(json!({}), "a"), &spec(strategy, "b"))
                .map(|pods| (pods.way, pods.max_unavailable, pods.partition))
        };
        let (set, one) = (WorkloadKind::StatefulSet, Some("1".to_owned()));
        for (kind, strategy, expected) in [
            (
                WorkloadKind::Deployment,
                json!({ "type": "RollingUpdate", "rollingUpdate": { "maxUnavailable": "25%" } }),
                Some((Way::Rolling, Some("25%".to_owned()), None)),
            ),
            (
                WorkloadKind::Deployment,
                json!({ "type": "Recreate" }),
                Some((Way::Together, None, None)),
            ),
            (
                set,
                json!({ "rollingUpdate": { "partition": 2 } }),
                Some((Way::Rolling, one, Some(2))),
            ),
            (
                WorkloadKind::DaemonSet,
                json!({ "type": "OnDelete" }),
                Some((Way::OnDelete, None, None)),
            ),
            (WorkloadKind::Job, json!({}), None),
        ] {
            assert_eq!(way(kind, strategy), expected, "{kind:?}");
        }
        let same = spec(json!({}), "a");
        assert_eq!(replaced(WorkloadKind::Deployment, &same, &same), None);
    }
}
