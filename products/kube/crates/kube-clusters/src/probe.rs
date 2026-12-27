use std::collections::{BTreeMap, BTreeSet};
use std::slice;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::futures::future::{join_all, ready};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_kube_client::ownership::{self, Application};
use keel_kube_client::{
    Access as Question, CertificateFault, Client, Error, Kind as WorkloadKind, Namespace,
    ObjectKind, Scope, TableQuery, Workload,
};

use crate::access::{Granted, Rights};
use crate::address::{self, Address, Fault};
use crate::given::{Fields, Place, SERVER};
use crate::kinds::{self, Resources};
use crate::object_place::{ERROR_KIND, ObjectAddress};
use crate::poll::{self, PLACES_AT_ONCE, Way, is_system};
use crate::snapshots::ROWS;

pub(crate) const PROOF: Duration = Duration::from_secs(4);
const LIMIT: Duration = Duration::from_secs(20);
const PODS_LIMIT: Duration = Duration::from_secs(5);
const POD: ObjectKind = ObjectKind::new("", "v1", "pods", "Pod", true);
const SUFFIX_MAX: usize = 32;
const PLACES_CAP: usize = 20;
const QUESTIONS_CAP: usize = 200;
pub(crate) const UPDATE: &str = "update";
pub(crate) const DELETE: &str = "delete";
const CHANGE: [&str; 2] = ["patch", UPDATE];
const LOOK: [&str; 2] = ["get", "list"];
const LIST: [&str; 1] = ["list"];
const ENTER: [&str; 2] = ["create", "get"];
const ANY: [&str; 1] = ["*"];
const EVERYTHING: [(&str, &str); 1] = [("*", "*")];
const SECRETS: [(&str, &str); 1] = [("", "secrets")];
const TERMINAL: [(&str, &str); 1] = [("", "pods/exec")];
const WORKLOADS: [(&str, &str); 1] = [("apps", "deployments")];
const SETTINGS: [(&str, &str); 3] = [
    ("", "configmaps"),
    ("", "services"),
    ("networking.k8s.io", "ingresses"),
];
const SEES: (&str, (&str, &str)) = ("list", ("", "pods"));
const CHANGES: (&str, (&str, &str)) = ("patch", ("apps", "deployments"));
const OPENS: (&str, (&str, &str)) = ("list", ("", "secrets"));
const ENTERS: (&str, (&str, &str)) = ("create", ("", "pods/exec"));
const HOLDS_ALL: (&str, (&str, &str)) = ("*", ("*", "*"));
const LISTS: (&str, (&str, &str)) = ("list", ("apps", "deployments"));
const RIGHT: &str = "kube.cluster.error.right";
const METRICS: &str = "kube.cluster.error.metrics";
const ANSWER: &str = "kube.cluster.error.answer";
const UNREACHABLE: &str = "kube.cluster.error.unreachable";
const TIMEOUT: &str = "kube.cluster.error.timeout";
const UNAUTHORIZED: &str = "kube.cluster.error.unauthorized";
const SLOW: &str = "kube.cluster.error.slow";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterCheckSubject",
    rename_all = "snake_case"
)]
enum Subject {
    Answers,
    Certificate,
    Change,
    Secrets,
    Terminal,
    Metrics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterCheckVerdict",
    rename_all = "snake_case"
)]
enum Verdict {
    Yes,
    No,
    AsChosen,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterCheckRow",
    rename_all = "camelCase"
)]
pub(crate) struct CheckRow {
    check: Subject,
    namespace: Option<String>,
    result: Verdict,
    reason: Option<String>,
    version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterManaged",
    rename_all = "camelCase"
)]
pub(crate) struct Managed {
    manager: String,
    workloads: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterFound",
    rename_all = "camelCase"
)]
pub(crate) struct Found {
    nodes: Option<usize>,
    workloads: Option<usize>,
    managers: Option<Vec<Managed>>,
    namespaces: Option<Vec<FoundNamespace>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterFoundNamespace")]
struct FoundNamespace {
    name: String,
    system: bool,
    pods: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Proof {
    pub place: String,
    pub version: String,
}

pub(crate) type Judged = Option<Result<bool, Error>>;

pub(crate) struct Held {
    pub see: Judged,
    pub change: Judged,
    pub secrets: Judged,
    pub terminal: Judged,
    pub everything: Judged,
    pub elsewhere: Judged,
    pub is_complete: bool,
}

struct Right {
    is_chosen: bool,
    places: usize,
    in_first: usize,
    questions: Vec<Question>,
}

impl CheckRow {
    fn new(check: Subject, result: Verdict) -> Self {
        Self {
            check,
            namespace: None,
            result,
            reason: None,
            version: None,
        }
    }

    fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    fn within(mut self, namespace: Option<&Namespace>) -> Self {
        self.namespace = namespace.map(ToString::to_string);
        self
    }

    fn judged(check: Subject, answer: &Result<bool, Error>, missing: &str) -> Self {
        match answer {
            Ok(true) => Self::new(check, Verdict::Yes),
            Ok(false) => Self::new(check, Verdict::No).because(missing),
            Err(error) => Self::new(check, Verdict::Unknown).because(reason(error)),
        }
    }
}

pub(crate) fn reason(error: &Error) -> String {
    match error.cause() {
        Error::Unreachable { .. } => UNREACHABLE.to_owned(),
        Error::Timeout { .. } => TIMEOUT.to_owned(),
        Error::Unauthorized { .. } | Error::Certificate(CertificateFault::ClientRefused) => {
            UNAUTHORIZED.to_owned()
        }
        Error::Forbidden { .. } => "kube.cluster.error.forbidden".to_owned(),
        Error::Certificate(fault) => format!("kube.cluster.error.certificate.{}", fault.key()),
        Error::Closed => ERROR_KIND.to_owned(),
        Error::NotFound { .. }
        | Error::Conflict { .. }
        | Error::Exists { .. }
        | Error::Invalid { .. }
        | Error::TooLarge
        | Error::Broken { .. }
        | Error::NoWebSocket(_)
        | Error::Unsent(_) => ANSWER.to_owned(),
    }
}

pub(crate) fn is_out_of_reach(reason: &str) -> bool {
    [UNREACHABLE, TIMEOUT, Fault::Unresolved.key()].contains(&reason)
}

fn is_about_the_key(error: &Error) -> bool {
    matches!(
        error.cause(),
        Error::Unauthorized { .. }
            | Error::Forbidden { .. }
            | Error::Certificate(
                CertificateFault::ClientRefused
                    | CertificateFault::ClientCertificate
                    | CertificateFault::ClientKey
            )
    )
}

async fn within<T>(
    until: Instant,
    call: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    timeout_at(until, call)
        .await
        .unwrap_or(Err(Error::Timeout { sent: true }))
}

async fn version(client: &Client) -> Result<String, Error> {
    let version = client.version().await?.text;
    if is_version(&version) {
        Ok(version)
    } else {
        Err(Error::Broken {
            status: None,
            text: "the version of the cluster is not a version".to_owned(),
        })
    }
}

fn is_version(text: &str) -> bool {
    let mut parts = text.splitn(3, '.');
    let whole = |part: Option<&str>| {
        part.is_some_and(|part| {
            !part.is_empty() && part.len() <= 4 && part.bytes().all(|byte| byte.is_ascii_digit())
        })
    };
    whole(parts.next())
        && whole(parts.next())
        && parts.next().is_none_or(|rest| {
            let end = rest.find(['-', '+']).unwrap_or(rest.len());
            let (patch, suffix) = rest.split_at(end);
            whole(Some(patch))
                && suffix.len() <= SUFFIX_MAX
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(&byte))
        })
}

pub(crate) async fn prove(
    place: Place,
    panel: Option<&Address>,
    fields: Fields,
) -> Result<(Proof, Client)> {
    let print = place.print();
    let asked = async {
        let server = address::verify(&place.address, panel).await?;
        let client = place
            .client(server)
            .map_err(|error| refusal(&error, fields))?;
        let version = version(&client)
            .await
            .map_err(|error| refusal(&error, fields))?;
        Ok::<_, KeelError>((version, client))
    };
    let (version, client) = tokio::time::timeout(PROOF, asked)
        .await
        .unwrap_or_else(|_| {
            Err(KeelError::validation(SLOW)
                .field(SERVER)
                .param("seconds", PROOF.as_secs()))
        })?;
    let proof = Proof {
        place: print,
        version,
    };
    Ok((proof, client))
}

fn refusal(error: &Error, fields: Fields) -> KeelError {
    let field = match error.cause() {
        _ if is_about_the_key(error) => fields.key,
        Error::Certificate(CertificateFault::UnknownIssuer | CertificateFault::Authority) => {
            fields.authority
        }
        _ => SERVER,
    };
    KeelError::validation(reason(error)).field(field)
}

pub(crate) async fn examine(
    place: Place,
    panel: Option<&Address>,
    granted: &Granted,
    fields: Fields,
) -> Result<(Vec<CheckRow>, Option<Found>)> {
    let until = Instant::now() + LIMIT;
    let server = match timeout_at(until, address::verify(&place.address, panel)).await {
        Ok(Ok(server)) => server,
        Ok(Err(Fault::Unresolved)) => {
            return Ok((unanswered(granted, Fault::Unresolved.key()), None));
        }
        Ok(Err(fault)) => return Err(fault.into()),
        Err(_) => {
            let silent = reason(&Error::Timeout { sent: false });
            return Ok((unanswered(granted, &silent), None));
        }
    };
    let client = place
        .client(server)
        .map_err(|error| refusal(&error, fields))?;
    let version = match within(until, version(&client)).await {
        Ok(version) => version,
        Err(error) => return Ok((refused(granted, &error), None)),
    };
    let (changes, secrets, terminal, metrics, found, namespaces) = tokio::join!(
        changes(&client, granted, until),
        secrets(&client, granted, until),
        terminal(&client, granted, until),
        metrics(&client, until),
        found(&client, granted, until),
        namespaces(&client, granted, until),
    );
    let found = Found {
        namespaces,
        ..found
    };
    let mut answers = CheckRow::new(Subject::Answers, Verdict::Yes);
    answers.version = Some(version);
    let mut rows = vec![answers, CheckRow::new(Subject::Certificate, Verdict::Yes)];
    rows.extend(changes);
    rows.push(secrets);
    rows.extend(terminal);
    rows.push(metrics);
    Ok((rows, Some(found)))
}

fn unanswered(granted: &Granted, reason: &str) -> Vec<CheckRow> {
    let mut rows = vec![
        CheckRow::new(Subject::Answers, Verdict::No).because(reason),
        CheckRow::new(Subject::Certificate, Verdict::Unknown).because(reason),
    ];
    rows.extend(unasked(granted, reason));
    rows
}

fn refused(granted: &Granted, error: &Error) -> Vec<CheckRow> {
    let reason = reason(error);
    let certificate = match error.cause() {
        Error::Unreachable { .. } | Error::Timeout { .. } => {
            CheckRow::new(Subject::Certificate, Verdict::Unknown).because(reason.as_str())
        }
        Error::Certificate(fault) if *fault != CertificateFault::ClientRefused => {
            CheckRow::new(Subject::Certificate, Verdict::No).because(reason.as_str())
        }
        _ => CheckRow::new(Subject::Certificate, Verdict::Yes),
    };
    let mut rows = vec![
        CheckRow::new(Subject::Answers, Verdict::No).because(reason.as_str()),
        certificate,
    ];
    rows.extend(unasked(granted, &reason));
    rows
}

fn unasked(granted: &Granted, reason: &str) -> Vec<CheckRow> {
    let unknown = |check| CheckRow::new(check, Verdict::Unknown).because(reason);
    let mut rows: Vec<CheckRow> = places(&granted.scope)
        .into_iter()
        .map(|place| match granted.rights {
            Rights::View => CheckRow::new(Subject::Change, Verdict::AsChosen).within(place),
            Rights::Work | Rights::Full => unknown(Subject::Change).within(place),
        })
        .collect();
    rows.push(if granted.secrets {
        unknown(Subject::Secrets)
    } else {
        CheckRow::new(Subject::Secrets, Verdict::AsChosen)
    });
    if granted.terminal {
        rows.push(unknown(Subject::Terminal));
    }
    rows.push(unknown(Subject::Metrics));
    rows
}

fn places(scope: &Scope) -> Vec<Option<&Namespace>> {
    match scope {
        Scope::All | Scope::Except(_) => vec![None],
        Scope::Named(names) => names.iter().map(Some).collect(),
    }
}

fn placed(question: Question, place: Option<&Namespace>) -> Question {
    match place {
        Some(namespace) => question.within(namespace),
        None => question,
    }
}

fn question(verb: &str, group: &str, resource: &str) -> Question {
    match resource.split_once('/') {
        Some((resource, part)) => Question::new(verb, group, resource).subresource(part),
        None => Question::new(verb, group, resource),
    }
}

fn asking(verbs: &[&str], resources: &[(&str, &str)], place: Option<&Namespace>) -> Vec<Question> {
    let mut questions = Vec::with_capacity(verbs.len() * resources.len());
    for (group, resource) in resources {
        for verb in verbs {
            questions.push(placed(question(verb, group, resource), place));
        }
    }
    questions
}

async fn allowed(
    client: &Client,
    verbs: &[&str],
    resources: &[(&str, &str)],
    places: &[Option<&Namespace>],
    until: Instant,
) -> Result<Vec<bool>, Error> {
    let questions: Vec<Question> = places
        .iter()
        .flat_map(|place| asking(verbs, resources, *place))
        .collect();
    let answers = within(until, client.can_i(&questions)).await?;
    Ok(answers
        .chunks(verbs.len() * resources.len())
        .map(|answers| answers.iter().all(|allowed| *allowed))
        .collect())
}

async fn changes(client: &Client, granted: &Granted, until: Instant) -> Vec<CheckRow> {
    let places = places(&granted.scope);
    if granted.rights == Rights::View {
        return places
            .into_iter()
            .map(|place| CheckRow::new(Subject::Change, Verdict::AsChosen).within(place))
            .collect();
    }
    let row = |place: Option<&Namespace>, answer: Result<bool, Error>| {
        CheckRow::judged(Subject::Change, &answer, RIGHT).within(place)
    };
    let workloads = match allowed(client, &CHANGE, &WORKLOADS, &places, until).await {
        Ok(workloads) => workloads,
        Err(error) => {
            return places
                .into_iter()
                .map(|place| row(place, Err(error.clone())))
                .collect();
        }
    };
    let open: Vec<Option<&Namespace>> = places
        .iter()
        .zip(&workloads)
        .filter_map(|(place, workloads)| workloads.then_some(*place))
        .collect();
    let mut settings = allowed(client, &CHANGE, &SETTINGS, &open, until)
        .await
        .map(Vec::into_iter);
    places
        .into_iter()
        .zip(workloads)
        .map(|(place, workloads)| {
            let answer = match &mut settings {
                _ if !workloads => Ok(false),
                Ok(settings) => Ok(settings.next().unwrap_or(false)),
                Err(error) => Err(error.clone()),
            };
            row(place, answer)
        })
        .collect()
}

async fn secrets(client: &Client, granted: &Granted, until: Instant) -> CheckRow {
    if !granted.secrets {
        return CheckRow::new(Subject::Secrets, Verdict::AsChosen);
    }
    let answer = everywhere(client, &LOOK, &SECRETS, granted, until).await;
    CheckRow::judged(Subject::Secrets, &answer, RIGHT)
}

async fn terminal(client: &Client, granted: &Granted, until: Instant) -> Option<CheckRow> {
    if !granted.terminal {
        return None;
    }
    let answer = everywhere(client, &ENTER, &TERMINAL, granted, until).await;
    Some(CheckRow::judged(Subject::Terminal, &answer, RIGHT))
}

async fn everywhere(
    client: &Client,
    verbs: &[&str],
    resources: &[(&str, &str)],
    granted: &Granted,
    until: Instant,
) -> Result<bool, Error> {
    let places = places(&granted.scope);
    allowed(client, verbs, resources, &places, until)
        .await
        .map(|answers| answers.iter().all(|allowed| *allowed))
}

impl Right {
    fn new(
        is_chosen: bool,
        scope: &Scope,
        verbs: &[&str],
        resources: &[(&str, &str)],
        (verb, resource): (&str, (&str, &str)),
    ) -> Self {
        let places = places(scope);
        let mut questions = Vec::new();
        for (number, place) in places.iter().enumerate() {
            questions.extend(match number {
                0 => asking(verbs, resources, *place),
                _ => asking(&[verb], &[resource], *place),
            });
        }
        Self {
            is_chosen,
            places: places.len(),
            in_first: verbs.len() * resources.len(),
            questions,
        }
    }

    fn remaining(asked @ (verb, resource): (&str, (&str, &str))) -> Self {
        Self::new(false, &Scope::All, &[verb], &[resource], asked)
    }

    fn with_whole(mut self, resources: &[(&str, &str)]) -> Self {
        let whole = asking(&LIST, resources, None);
        self.in_first += whole.len();
        self.questions.splice(0..0, whole);
        self
    }

    fn holds(&self, answers: &[bool]) -> bool {
        let first = answers.iter().take(self.in_first).all(|allowed| *allowed);
        let mut others = answers.iter().skip(self.in_first);
        if self.is_chosen {
            first && others.all(|allowed| *allowed)
        } else {
            first || others.any(|allowed| *allowed)
        }
    }
}

fn rights(granted: &Granted, kinds: &Resources) -> [Right; 4] {
    let scope = &granted.scope;
    let changed = [&WORKLOADS[..], &SETTINGS[..]].concat();
    let change = match granted.rights {
        Rights::View => Right::new(false, scope, &CHANGE, &WORKLOADS, CHANGES),
        Rights::Work => Right::new(true, scope, &CHANGE, &changed, CHANGES),
        Rights::Full => Right::new(true, scope, &ANY, &EVERYTHING, HOLDS_ALL),
    };
    [
        change,
        Right::new(granted.secrets, scope, &LOOK, &SECRETS, OPENS),
        Right::new(granted.terminal, scope, &ENTER, &TERMINAL, ENTERS),
        Right::new(true, &granted.permitted(), &LIST, &kinds.placed, SEES).with_whole(&kinds.whole),
    ]
}

fn remains(granted: &Granted) -> [Option<Right>; 2] {
    let is_named = matches!(granted.scope, Scope::Named(_));
    let elsewhere = match granted.rights {
        Rights::View => LISTS,
        Rights::Work | Rights::Full => CHANGES,
    };
    [
        (is_named || granted.rights != Rights::Full).then(|| Right::remaining(HOLDS_ALL)),
        is_named.then(|| Right::remaining(elsewhere)),
    ]
}

fn due(granted: &Granted, kinds: &Resources) -> [Option<Right>; 6] {
    let [change, secrets, terminal, see] = rights(granted, kinds).map(Some);
    let [everything, elsewhere] = remains(granted);
    [change, secrets, terminal, see, everything, elsewhere]
}

fn fitting(rights: [Option<Right>; 6]) -> [Option<Right>; 6] {
    let mut left = QUESTIONS_CAP;
    rights.map(|right| {
        right.filter(|right| {
            let count = right.questions.len();
            let fits = (1..=PLACES_CAP).contains(&right.places) && (1..=left).contains(&count);
            if fits {
                left -= count;
            }
            fits
        })
    })
}

async fn judged(client: &Client, right: Option<Right>, until: Instant) -> Judged {
    let right = right?;
    let answers = within(until, client.can_i(&right.questions)).await;
    Some(answers.map(|answers| right.holds(&answers)))
}

pub(crate) async fn held(client: &Client, granted: &Granted, until: Instant) -> Held {
    let due = due(granted, &kinds::resources(&granted.permitted()));
    let count = due.iter().flatten().count();
    let asked = fitting(due);
    let is_complete = asked.iter().flatten().count() == count;
    let [change, secrets, terminal, see, everything, elsewhere] = asked;
    let (change, secrets, terminal, see, everything, elsewhere) = tokio::join!(
        judged(client, change, until),
        judged(client, secrets, until),
        judged(client, terminal, until),
        judged(client, see, until),
        judged(client, everything, until),
        judged(client, elsewhere, until),
    );
    Held {
        see,
        change,
        secrets,
        terminal,
        everything,
        elsewhere,
        is_complete,
    }
}

fn about(verb: &str, address: &ObjectAddress) -> Question {
    let (group, resource) = address.kind.resource();
    placed(
        Question::new(verb, group, resource),
        address.namespace.as_ref(),
    )
}

async fn refuses(
    client: &Client,
    question: Question,
    address: &ObjectAddress,
    until: Instant,
) -> bool {
    match within(until, client.can_i(slice::from_ref(&question))).await {
        Ok(answers) => answers.contains(&false),
        Err(error) => {
            tracing::warn!(
                cluster = %address.cluster,
                verb = question.verb,
                kind = %address.kind,
                reason = reason(&error),
                "the cluster did not say whether the account may do this"
            );
            false
        }
    }
}

pub(crate) async fn withholds_kind(
    client: &Client,
    verb: &str,
    address: &ObjectAddress,
    until: Instant,
) -> bool {
    refuses(client, about(verb, address), address, until).await
}

pub(crate) async fn withholds_object(
    client: &Client,
    verb: &str,
    address: &ObjectAddress,
    until: Instant,
) -> bool {
    let question = about(verb, address).named(&address.name);
    refuses(client, question, address, until).await
}

pub(crate) async fn withholds(
    client: &Client,
    verb: &str,
    address: &ObjectAddress,
    until: Instant,
) -> bool {
    withholds_kind(client, verb, address, until).await
        && withholds_object(client, verb, address, until).await
}

async fn metrics(client: &Client, until: Instant) -> CheckRow {
    let answer = match within(until, client.node_usage()).await {
        Ok(usage) => Ok(usage.is_some()),
        Err(Error::Forbidden { .. }) => {
            return CheckRow::new(Subject::Metrics, Verdict::No).because(RIGHT);
        }
        Err(error) => Err(error),
    };
    CheckRow::judged(Subject::Metrics, &answer, METRICS)
}

async fn found(client: &Client, granted: &Granted, until: Instant) -> Found {
    let way = Way::of(granted);
    let listed = WorkloadKind::ALL.map(|kind| poll::list(client, kind, &way, until));
    let (nodes, applications, listed) = tokio::join!(
        within(until, client.nodes()),
        applications(client, granted, until),
        join_all(listed),
    );
    let nodes = known("nodes", nodes).map(|nodes| nodes.len());
    if listed.iter().any(|(_, read)| read.is_empty()) {
        return Found {
            nodes,
            workloads: None,
            managers: None,
            namespaces: None,
        };
    }
    let workloads: Vec<Workload> = listed.into_iter().flat_map(|(found, _)| found).collect();
    let managers = applications.map(|applications| {
        let mut managers: BTreeMap<&str, usize> = BTreeMap::new();
        for owner in workloads
            .iter()
            .filter_map(|workload| ownership::of(workload, &applications))
        {
            *managers.entry(owner.tool.manager()).or_default() += 1;
        }
        managers
            .into_iter()
            .map(|(manager, workloads)| Managed {
                manager: manager.to_owned(),
                workloads,
            })
            .collect()
    });
    Found {
        nodes,
        workloads: Some(workloads.len()),
        managers,
        namespaces: None,
    }
}

async fn applications(
    client: &Client,
    granted: &Granted,
    until: Instant,
) -> Option<Vec<Application>> {
    let places: Vec<Scope> = match granted.permitted() {
        Scope::Named(names) => names
            .into_iter()
            .map(|name| Scope::Named([name].into()))
            .collect(),
        whole @ (Scope::All | Scope::Except(_)) => vec![whole],
    };
    let asked: Vec<_> = places
        .into_iter()
        .map(|place| async move { within(until, client.applications(&place)).await })
        .collect();
    let answers: Vec<_> = stream::iter(asked)
        .buffer_unordered(PLACES_AT_ONCE)
        .filter_map(|read| ready(known("applications", read)))
        .collect()
        .await;
    (!answers.is_empty()).then(|| answers.into_iter().flatten().flatten().collect())
}

async fn namespaces(
    client: &Client,
    granted: &Granted,
    until: Instant,
) -> Option<Vec<FoundNamespace>> {
    let permitted = granted.permitted();
    let (names, pods) = tokio::join!(
        within(until, client.namespaces()),
        pods(client, &permitted, until.min(Instant::now() + PODS_LIMIT)),
    );
    let names: BTreeSet<Namespace> = known("namespaces", names)?
        .iter()
        .filter_map(|entry| Namespace::parse(&entry.name).ok())
        .collect();
    let counted = |name: &Namespace| {
        let (counts, closed) = pods.as_ref()?;
        let is_counted = permitted.covers(name) && !closed.contains(name);
        is_counted.then(|| counts.get(name).copied().unwrap_or_default())
    };
    let found = names.iter().map(|name| FoundNamespace {
        name: name.to_string(),
        system: is_system(name.as_str()),
        pods: counted(name),
    });
    Some(found.collect())
}

async fn pods(
    client: &Client,
    permitted: &Scope,
    until: Instant,
) -> Option<(BTreeMap<Namespace, usize>, Vec<Namespace>)> {
    let query = TableQuery {
        rows: ROWS,
        labels: &[],
    };
    let table = known(
        "pods",
        within(until, client.table(&POD, permitted, query)).await,
    )?;
    if table.cut {
        return None;
    }
    let mut counts = BTreeMap::new();
    for pod in table.rows {
        *counts.entry(pod.namespace?).or_default() += 1;
    }
    Some((counts, table.closed))
}

fn known<T>(what: &str, read: Result<T, Error>) -> Option<T> {
    read.inspect_err(|error| {
        tracing::debug!(
            what,
            reason = reason(error),
            "a check of a cluster is not whole"
        )
    })
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn granted(rights: Rights, namespaces: usize) -> Granted {
        let name = |number| Namespace::parse(&format!("n{number}")).expect("a namespace");
        Granted {
            rights,
            scope: Scope::Named((0..namespaces).map(name).collect()),
            secrets: false,
            terminal: false,
            reads: Scope::All,
        }
    }

    #[test]
    fn a_right_that_does_not_fit_the_limits_is_not_asked() {
        for (rights, namespaces, kinds, expected) in [
            (Rights::View, 20, 70, [true, true, true, true, true, true]),
            (Rights::Work, 20, 70, [true, true, true, true, true, true]),
            (Rights::Full, 20, 70, [true, true, true, true, true, true]),
            (
                Rights::Work,
                21,
                70,
                [false, false, false, true, true, true],
            ),
            (
                Rights::View,
                21,
                70,
                [false, false, false, false, true, true],
            ),
            (Rights::View, 1, 201, [true, true, true, false, true, true]),
            (Rights::View, 1, 194, [true, true, true, true, false, false]),
            (Rights::View, 1, 193, [true, true, true, true, true, false]),
            (
                Rights::View,
                0,
                70,
                [false, false, false, false, true, true],
            ),
        ] {
            let resources = Resources {
                placed: vec![("", "pods"); kinds],
                ..Resources::default()
            };
            let asked = due(&granted(rights, namespaces), &resources);
            let fits = fitting(asked).map(|right| right.is_some());
            assert_eq!(fits, expected, "{rights:?} {namespaces} {kinds}");
        }
    }

    #[test]
    fn every_right_is_asked_at_the_limit_and_a_kind_without_a_namespace_once() {
        for rights in [Rights::View, Rights::Work, Rights::Full] {
            let granted = granted(rights, PLACES_CAP);
            let kinds = kinds::resources(&granted.permitted());
            let [.., see] = super::rights(&granted, &kinds);
            let places = |plural: &str| -> Vec<Option<&Namespace>> {
                let own = see
                    .questions
                    .iter()
                    .filter(|asked| asked.resource == plural);
                own.map(|asked| asked.namespace.as_ref()).collect()
            };
            assert_eq!(places("nodes"), [None], "{rights:?}");
            let outside = usize::from(rights != Rights::View);
            assert_eq!(places("persistentvolumes").len(), outside, "{rights:?}");
            let asked = fitting(due(&granted, &kinds));
            assert!(asked.iter().all(Option::is_some), "{rights:?}");
        }
    }

    #[test]
    fn a_terminal_is_asked_of_a_part_of_a_pod_in_every_chosen_namespace() {
        let [_, _, terminal, _] = super::rights(&granted(Rights::View, 2), &Resources::default());
        let asked: Vec<_> = terminal
            .questions
            .iter()
            .map(|asked| {
                let Question {
                    verb,
                    resource,
                    subresource,
                    namespace,
                    ..
                } = asked;
                let namespace = namespace.as_ref().map(Namespace::as_str);
                (
                    verb.as_str(),
                    resource.as_str(),
                    subresource.as_deref(),
                    namespace,
                )
            })
            .collect();
        assert_eq!(
            asked,
            [
                ("create", "pods", Some("exec"), Some("n0")),
                ("get", "pods", Some("exec"), Some("n0")),
                ("create", "pods", Some("exec"), Some("n1")),
            ]
        );
    }

    #[test]
    fn a_chosen_right_holds_everywhere_and_a_former_one_anywhere() {
        let [former, ..] = super::rights(&granted(Rights::View, 3), &Resources::default());
        let [chosen, ..] = super::rights(&granted(Rights::Full, 3), &Resources::default());
        for (right, answers, expected) in [
            (&former, vec![true, false, false, false], false),
            (&former, vec![true, true, false, false], true),
            (&former, vec![false, false, false, true], true),
            (&chosen, vec![true, true, true], true),
            (&chosen, vec![true, false, true], false),
            (&chosen, vec![false, true, true], false),
        ] {
            assert_eq!(right.questions.len(), answers.len());
            assert_eq!(right.holds(&answers), expected, "{answers:?}");
        }
    }

    #[test]
    fn only_a_version_is_taken_for_the_version_of_a_cluster() {
        for text in ["1.33.6", "1.31", "1.33.6+k3s1", "1.33.6-eks-abc_123"] {
            assert!(is_version(text), "{text}");
        }
        for text in [
            "",
            "1",
            "1.",
            "1.33.",
            "eyJhbGciOiJSUzI1NiJ9.c2VjcmV0.signature",
            "1.33.6 <b>",
            "1.33.x",
        ] {
            assert!(!is_version(text), "{text}");
        }
        for (length, taken) in [(SUFFIX_MAX, true), (SUFFIX_MAX + 1, false)] {
            let text = format!("1.33.6-{}", "a".repeat(length - 1));
            assert_eq!(is_version(&text), taken, "{text}");
        }
    }
}
