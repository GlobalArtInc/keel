use std::collections::BTreeMap;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_kube_client::ownership;
use keel_kube_client::{
    Access as Question, CertificateFault, Client, Error, Kind as WorkloadKind, Namespace, Scope,
};

use crate::access::{Granted, Rights};
use crate::address::{self, Address, Fault};
use crate::given::{Fields, Place, SERVER};
use crate::kinds;
use crate::object_place::ObjectAddress;

pub(crate) const PROOF: Duration = Duration::from_secs(4);
const LIMIT: Duration = Duration::from_secs(20);
const SUFFIX_MAX: usize = 32;
const PLACES_CAP: usize = 20;
const QUESTIONS_CAP: usize = 200;
pub(crate) const UPDATE: &str = "update";
pub(crate) const DELETE: &str = "delete";
const CHANGE: [&str; 2] = ["patch", UPDATE];
const LOOK: [&str; 2] = ["get", "list"];
const LIST: [&str; 1] = ["list"];
const ANY: [&str; 1] = ["*"];
const EVERYTHING: [(&str, &str); 1] = [("*", "*")];
const SECRETS: [(&str, &str); 1] = [("", "secrets")];
const WORKLOADS: [(&str, &str); 1] = [("apps", "deployments")];
const SETTINGS: [(&str, &str); 3] = [
    ("", "configmaps"),
    ("", "services"),
    ("networking.k8s.io", "ingresses"),
];
const RIGHT: &str = "kube.cluster.error.right";
const METRICS: &str = "kube.cluster.error.metrics";
const ANSWER: &str = "kube.cluster.error.answer";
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
        Error::Unreachable { .. } => "kube.cluster.error.unreachable".to_owned(),
        Error::Timeout { .. } => "kube.cluster.error.timeout".to_owned(),
        Error::Unauthorized { .. } | Error::Certificate(CertificateFault::ClientRefused) => {
            UNAUTHORIZED.to_owned()
        }
        Error::Forbidden { .. } => "kube.cluster.error.forbidden".to_owned(),
        Error::Certificate(fault) => format!("kube.cluster.error.certificate.{}", fault.key()),
        Error::NotFound { .. }
        | Error::Conflict { .. }
        | Error::Invalid { .. }
        | Error::TooLarge
        | Error::Broken { .. }
        | Error::Unsent(_) => ANSWER.to_owned(),
    }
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
    let (changes, secrets, metrics, found) = tokio::join!(
        changes(&client, granted, until),
        secrets(&client, granted, until),
        metrics(&client, until),
        found(&client, granted, until),
    );
    let mut answers = CheckRow::new(Subject::Answers, Verdict::Yes);
    answers.version = Some(version);
    let mut rows = vec![answers, CheckRow::new(Subject::Certificate, Verdict::Yes)];
    rows.extend(changes);
    rows.push(secrets);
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
    rows.push(unknown(Subject::Metrics));
    rows
}

fn places(scope: &Scope) -> Vec<Option<&Namespace>> {
    match scope {
        Scope::All => vec![None],
        Scope::Named(names) => names.iter().map(Some).collect(),
    }
}

async fn allowed(
    client: &Client,
    verbs: &[&str],
    resources: &[(&str, &str)],
    places: &[Option<&Namespace>],
    until: Instant,
) -> Result<Vec<bool>, Error> {
    let mut questions = Vec::new();
    for place in places {
        for (group, resource) in resources {
            for verb in verbs {
                let question = Question::new(verb, group, resource);
                questions.push(match place {
                    Some(namespace) => question.within(namespace),
                    None => question,
                });
            }
        }
    }
    let answers = within(until, client.can_i(&questions)).await?;
    Ok(answers
        .chunks(verbs.len() * resources.len())
        .map(|answers| answers.iter().all(|allowed| *allowed))
        .collect())
}

async fn changeable(
    client: &Client,
    places: &[Option<&Namespace>],
    until: Instant,
) -> Vec<Result<bool, Error>> {
    let workloads = match allowed(client, &CHANGE, &WORKLOADS, places, until).await {
        Ok(workloads) => workloads,
        Err(error) => return places.iter().map(|_| Err(error.clone())).collect(),
    };
    let open: Vec<Option<&Namespace>> = places
        .iter()
        .zip(&workloads)
        .filter_map(|(place, workloads)| workloads.then_some(*place))
        .collect();
    let mut settings = allowed(client, &CHANGE, &SETTINGS, &open, until)
        .await
        .map(Vec::into_iter);
    workloads
        .into_iter()
        .map(|workloads| match &mut settings {
            _ if !workloads => Ok(false),
            Ok(settings) => Ok(settings.next().unwrap_or(false)),
            Err(error) => Err(error.clone()),
        })
        .collect()
}

async fn changes(client: &Client, granted: &Granted, until: Instant) -> Vec<CheckRow> {
    let places = places(&granted.scope);
    if granted.rights == Rights::View {
        return places
            .into_iter()
            .map(|place| CheckRow::new(Subject::Change, Verdict::AsChosen).within(place))
            .collect();
    }
    let answers = changeable(client, &places, until).await;
    places
        .into_iter()
        .zip(&answers)
        .map(|(place, answer)| CheckRow::judged(Subject::Change, answer, RIGHT).within(place))
        .collect()
}

async fn secrets(client: &Client, granted: &Granted, until: Instant) -> CheckRow {
    if !granted.secrets {
        return CheckRow::new(Subject::Secrets, Verdict::AsChosen);
    }
    let places = places(&granted.scope);
    let answer = allowed(client, &LOOK, &SECRETS, &places, until)
        .await
        .map(|answers| answers.iter().all(|allowed| *allowed));
    CheckRow::judged(Subject::Secrets, &answer, RIGHT)
}

fn fitting(places: usize, rights: [usize; 3]) -> [bool; 3] {
    let mut left = if places > PLACES_CAP {
        0
    } else {
        QUESTIONS_CAP
    };
    rights.map(|each| {
        let questions = each * places;
        let fits = (1..=left).contains(&questions);
        if fits {
            left -= questions;
        }
        fits
    })
}

async fn change(
    client: &Client,
    rights: Rights,
    places: &[Option<&Namespace>],
    until: Instant,
) -> Result<Vec<bool>, Error> {
    match rights {
        Rights::View => allowed(client, &CHANGE, &WORKLOADS, places, until).await,
        Rights::Work => changeable(client, places, until)
            .await
            .into_iter()
            .collect(),
        Rights::Full => allowed(client, &ANY, &EVERYTHING, places, until).await,
    }
}

async fn asked(
    fits: bool,
    is_chosen: bool,
    answers: impl Future<Output = Result<Vec<bool>, Error>>,
) -> Judged {
    if !fits {
        return None;
    }
    Some(answers.await.map(|answers| {
        if is_chosen {
            !answers.contains(&false)
        } else {
            answers.contains(&true)
        }
    }))
}

pub(crate) async fn held(client: &Client, granted: &Granted, until: Instant) -> Held {
    let places = places(&granted.scope);
    let kinds = kinds::resources();
    let of_change = match granted.rights {
        Rights::View => CHANGE.len() * WORKLOADS.len(),
        Rights::Work => CHANGE.len() * (WORKLOADS.len() + SETTINGS.len()),
        Rights::Full => ANY.len() * EVERYTHING.len(),
    };
    let of_secrets = LOOK.len() * SECRETS.len();
    let of_kinds = LIST.len() * kinds.len();
    let [may_change, may_open, may_see] = fitting(places.len(), [of_change, of_secrets, of_kinds]);
    let (see, change, secrets) = tokio::join!(
        asked(
            may_see,
            true,
            allowed(client, &LIST, &kinds, &places, until)
        ),
        asked(
            may_change,
            granted.rights != Rights::View,
            change(client, granted.rights, &places, until)
        ),
        asked(
            may_open,
            granted.secrets,
            allowed(client, &LOOK, &SECRETS, &places, until)
        ),
    );
    Held {
        see,
        change,
        secrets,
    }
}

pub(crate) async fn withholds(
    client: &Client,
    verb: &str,
    address: &ObjectAddress,
    until: Instant,
) -> bool {
    let (resource, place) = (address.kind.resource(), address.namespace.as_ref());
    match allowed(client, &[verb], &[resource], &[place], until).await {
        Ok(answers) => answers.contains(&false),
        Err(error) => {
            tracing::warn!(
                cluster = %address.cluster,
                verb,
                kind = %address.kind,
                reason = reason(&error),
                "the cluster did not say whether the account may do this"
            );
            false
        }
    }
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
    let scope = granted.reading();
    let nodes = known("nodes", within(until, client.nodes()).await).map(|nodes| nodes.len());
    let applications = within(until, client.applications(&scope)).await;
    let applications = known("applications", applications).map(Option::unwrap_or_default);
    let mut workloads = 0;
    let mut managers: BTreeMap<&str, usize> = BTreeMap::new();
    for kind in WorkloadKind::ALL {
        let listed = within(until, client.workloads(kind, &scope)).await;
        let Some(listed) = known("workloads", listed) else {
            return Found {
                nodes,
                workloads: None,
                managers: None,
            };
        };
        workloads += listed.len();
        for owner in listed
            .iter()
            .filter_map(|workload| ownership::of(workload, applications.as_deref()?))
        {
            *managers.entry(owner.tool.manager()).or_default() += 1;
        }
    }
    Found {
        nodes,
        workloads: Some(workloads),
        managers: applications.map(|_| {
            managers
                .into_iter()
                .map(|(manager, workloads)| Managed {
                    manager: manager.to_owned(),
                    workloads,
                })
                .collect()
        }),
    }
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

    #[test]
    fn a_right_that_does_not_fit_the_limit_of_questions_is_not_asked() {
        for (places, expected) in [
            (0, [false, false, false]),
            (1, [true, true, true]),
            (10, [true, true, true]),
            (11, [true, true, false]),
            (20, [true, true, false]),
            (21, [false, false, false]),
        ] {
            assert_eq!(fitting(places, [8, 2, 9]), expected, "{places}");
        }
        assert_eq!(fitting(20, [11, 2, 9]), [false, true, false]);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_chosen_right_holds_everywhere_and_a_former_one_anywhere() {
        let refused = Error::Timeout { sent: true };
        for (answers, is_chosen, expected) in [
            (vec![true, true], true, true),
            (vec![true, false], true, false),
            (vec![true, false], false, true),
            (vec![false, false], false, false),
        ] {
            let judged = asked(true, is_chosen, async { Ok(answers) }).await;
            assert_eq!(judged, Some(Ok(expected)));
        }
        for is_chosen in [true, false] {
            let failed = async { Err(refused.clone()) };
            assert_eq!(
                asked(true, is_chosen, failed).await,
                Some(Err(refused.clone()))
            );
            assert_eq!(
                asked(false, is_chosen, async { Ok(vec![true]) }).await,
                None
            );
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
