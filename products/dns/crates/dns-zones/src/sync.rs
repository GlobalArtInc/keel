use std::collections::HashSet;
use std::time::Duration;

use keel::client::{ANSWER_LIMIT, Answer as Answered, Client, Credential, Error, Refusal};
use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::{StreamExt, stream};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, Statement,
};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, CallerOptions, PeerLink};
use keel::sdk::tokio;
use keel::types::ErrorCode;
use keel_system::cron::api::{CronJob, JobRun, JobRunExt, owner};

use crate::bind::BindProvider;
use crate::primary::{self, APPLY, ApplyKey, ApplyZone, Change, PrimaryApply};
use crate::problems::BEHIND_FOR;
use crate::replica;
use crate::secondary::{self, MAX_BEHIND};
use crate::soa::{self, Question, Reply};
use crate::transfer::{EVERY_MINUTE, KeyName};
use crate::tsig::{ALGORITHM, LINKED, TsigSecret};

pub(crate) const JOB: &str = "dns.primary.sync";

pub(crate) const PULL: &str = "dns.secondary.pull";
const UNKNOWN: &str = "dns.secondary.error.unknown";
const PENDING: &str = "dns.secondary.error.pending";
const ERROR_PENDING: &str = "dns.primary.error.pending";
const ERROR_NOT_ADDED: &str = "dns.primary.error.not_added";
const ERROR_ANSWER: &str = "dns.primary.error.answer";
const ERROR_UNREACHABLE: &str = "dns.primary.error.unreachable";
const ERROR_UNEXPECTED: &str = "dns.primary.error.unexpected";
pub(crate) const ERROR_REFUSED: &str = "dns.primary.error.refused";
const ERROR_CLIENT: &str = "dns.primary.error.client";
const NOT_FOUND: &str = "keel.error.not_found";
const WAIT_FIELD: &str = "wait";
pub(crate) const TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PARALLEL: usize = 4;
const MAX_ZONES: usize = 10_000;
const DIGEST_LEN: usize = 64;
const SERIAL_MAX: i64 = u32::MAX as i64;
const VALUE_CAP: usize = 256;
const KEY_CAP: usize = 100;
pub(crate) const TIMED_OUT: &str = "the primary did not answer in time";
pub(crate) const NO_ADDRESS: &str = "the link has no address";
const STAMP_SYNCED: &str = "UPDATE dns_primary SET synced_at = $2, failed_at = NULL, \
     error = CASE WHEN failed_at IS NULL THEN error END, \
     error_params = CASE WHEN failed_at IS NULL THEN error_params END WHERE id = $1";
const STAMP_FAILED: &str =
    "UPDATE dns_primary SET failed_at = $2, error = $3, error_params = $4 WHERE id = $1";
const BEHIND: &str = "SELECT name FROM dns_replica WHERE primary_id = $1 AND state = 'active' \
     AND behind_since <= $2 ORDER BY behind_since, name LIMIT $3";
const MEASURED: &str = "UPDATE dns_replica r SET loaded = f.loaded, \
     behind_since = CASE WHEN f.behind THEN coalesce(r.behind_since, $2) END \
     FROM jsonb_to_recordset($1::jsonb) AS f(id text, serial bigint, loaded bigint, behind boolean) \
     WHERE r.id = f.id AND r.state = 'active' AND r.serial IS NOT DISTINCT FROM f.serial";
const UNMEASURED: &str = "UPDATE dns_replica SET loaded = NULL, behind_since = NULL \
     WHERE state <> 'active' AND (loaded IS NOT NULL OR behind_since IS NOT NULL)";

pub(crate) struct Full {
    pub(crate) key: KeyName,
    pub(crate) secret: TsigSecret,
    pub(crate) zones: Vec<(String, Option<i64>)>,
}

pub(crate) struct Answer {
    pub(crate) digest: String,
    pub(crate) full: Option<Full>,
    pub(crate) panel: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Wire {
    digest: Option<String>,
    #[serde(default)]
    key: Option<ApplyKey>,
    #[serde(default)]
    zones: Option<Vec<ApplyZone>>,
    #[serde(default)]
    panel: Option<String>,
}

pub(crate) enum Fetched {
    Answer(Answer),
    Failed(KeelError),
}

pub(crate) enum Waited {
    Fetched(Fetched),
    Refused,
}

type Called =
    std::result::Result<std::result::Result<Answered<Wire>, Error>, tokio::time::error::Elapsed>;

pub(crate) struct Applier {
    caller: Arc<dyn Caller>,
    principal: Principal,
    request_id: String,
}

impl Applier {
    pub(crate) fn new(caller: Arc<dyn Caller>, principal: Principal, request_id: &str) -> Self {
        Self {
            caller,
            principal,
            request_id: request_id.to_owned(),
        }
    }

    pub(crate) async fn apply(&self, params: &PrimaryApply) -> Result<()> {
        self.caller
            .call(
                self.principal.clone(),
                APPLY,
                serde_json::to_value(params)?,
                CallerOptions {
                    request_id: Some(self.request_id.clone()),
                    task: None,
                },
            )
            .await
            .map(drop)
    }
}

pub(crate) fn job(bind: Arc<BindProvider>) -> CronJob {
    CronJob::new(JOB, EVERY_MINUTE, move |run| {
        let bind = Arc::clone(&bind);
        async move { run_sync(&bind, &run).await }
    })
}

async fn run_sync(bind: &BindProvider, run: &JobRun) -> Result<()> {
    if bind.paused()? {
        return Ok(());
    }
    let db = run.db();
    let now = run.scheduled_at();
    let request = run.request_id();
    let applier = Applier::new(run.caller(), owner(), &request);
    let mut failed = None;
    if let Some(links) = bind.links()? {
        let live: HashSet<String> = links
            .listed(&db)
            .await?
            .into_iter()
            .map(|link| link.id.to_string())
            .collect();
        let (kept, gone): (Vec<primary::row::Model>, Vec<primary::row::Model>) =
            primary::linked(&db)
                .await?
                .into_iter()
                .partition(|row| row.peer_id.as_ref().is_some_and(|peer| live.contains(peer)));
        for row in gone {
            if let Err(error) = applier.apply(&change(&row, Change::Unlinked)?).await {
                failed.get_or_insert(error);
            }
        }
        let mut fetched: Vec<(usize, primary::row::Model, Fetched)> =
            stream::iter(kept.into_iter().enumerate())
                .map(|(order, row)| {
                    let db = &db;
                    async move {
                        let fetched = match (linked_of(&row), behind(db, &row.id, now).await) {
                            (Ok(peer), Ok(behind)) => match links.link(peer, db).await {
                                Ok(Some(link)) => {
                                    fetch(&link, row.digest.as_deref(), &behind).await
                                }
                                Ok(None) => Fetched::Failed(unreachable("", NO_ADDRESS)),
                                Err(error) => Fetched::Failed(error),
                            },
                            (Err(error), _) | (_, Err(error)) => Fetched::Failed(error),
                        };
                        (order, row, fetched)
                    }
                })
                .buffer_unordered(PARALLEL)
                .collect()
                .await;
        fetched.sort_by_key(|(order, _, _)| *order);
        for (_, row, fetched) in fetched {
            if let Err(error) = settle(&db, &applier, &row, fetched, now).await {
                failed.get_or_insert(error);
            }
        }
    }
    let settled = bind.settle_replicas(&db, &request, now, &[]).await;
    let measured = measure(bind, &db, now).await;
    settled?;
    if let Some(error) = failed {
        return Err(error);
    }
    measured
}

pub(crate) async fn behind(db: &Db, primary: &str, now: DateTime<Utc>) -> Result<Vec<String>> {
    let limit = i64::try_from(MAX_BEHIND).unwrap_or(i64::MAX);
    let mut names = Vec::new();
    for found in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            BEHIND,
            [primary.into(), (now - BEHIND_FOR).into(), limit.into()],
        ))
        .await?
    {
        names.push(found.try_get("", "name")?);
    }
    Ok(names)
}

async fn measure(bind: &BindProvider, db: &Db, now: DateTime<Utc>) -> Result<()> {
    let address = bind.query_address()?;
    let rows = replica::row::Entity::find()
        .filter(replica::row::Column::State.eq(replica::ACTIVE))
        .order_by_asc(replica::row::Column::Name)
        .all(db)
        .await?;
    let mut broken = None;
    let mut asked = Vec::with_capacity(rows.len());
    let mut questions = Vec::with_capacity(rows.len());
    for row in &rows {
        match question_of(row) {
            Ok((question, serial)) => {
                questions.push(question);
                asked.push((row, serial));
            }
            Err(error) => {
                broken.get_or_insert(error);
            }
        }
    }
    let replies = soa::loaded(address, &questions, soa::PACE).await?;
    let changed = changes(&asked, &replies);
    if !changed.is_empty() {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            MEASURED,
            [Value::Array(changed).into(), now.into()],
        ))
        .await?;
    }
    db.execute(Statement::from_string(DbBackend::Postgres, UNMEASURED))
        .await?;
    match broken {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn question_of(row: &replica::row::Model) -> Result<(Question, Option<u32>)> {
    let question = replica::is_name(&row.name)
        .then(|| Question::of(&row.name))
        .flatten()
        .ok_or_else(|| replica::stored(&row.id))?;
    let serial = row
        .serial
        .map(u32::try_from)
        .transpose()
        .map_err(|_| replica::stored(&row.id))?;
    Ok((question, serial))
}

fn changes(asked: &[(&replica::row::Model, Option<u32>)], replies: &[Reply]) -> Vec<Value> {
    asked
        .iter()
        .zip(replies)
        .filter_map(|((row, serial), reply)| {
            let loaded = match reply {
                Reply::Unasked => return None,
                Reply::Silent => None,
                Reply::Answered(loaded) => *loaded,
            };
            let behind = soa::behind(loaded, *serial);
            let loaded = loaded.map(i64::from);
            (loaded != row.loaded || behind != row.behind_since.is_some()).then(|| {
                json!({ "id": row.id, "serial": row.serial, "loaded": loaded, "behind": behind })
            })
        })
        .collect()
}

pub(crate) async fn fetch(link: &PeerLink, digest: Option<&str>, behind: &[String]) -> Fetched {
    let client = match client_of(link) {
        Ok(client) => client,
        Err(error) => return Fetched::Failed(error),
    };
    let params = asked_with(digest, behind);
    let called = tokio::time::timeout(TIMEOUT, client.call::<Wire>(PULL, params).send()).await;
    fetched(&client, called, digest)
}

pub(crate) async fn fetch_later(
    link: &PeerLink,
    digest: Option<&str>,
    behind: &[String],
    wait: u32,
) -> Waited {
    let limit = Duration::from_secs(u64::from(wait)) + TIMEOUT;
    let client = match client_for(link, ANSWER_LIMIT, limit) {
        Ok(client) => client,
        Err(error) => return Waited::Fetched(Fetched::Failed(error)),
    };
    let mut params = asked_with(digest, behind);
    params[WAIT_FIELD] = json!(wait);
    let called = tokio::time::timeout(limit, client.call::<Wire>(PULL, params).send()).await;
    match &called {
        Ok(Err(Error::Refused(refusal))) if refuses_wait(refusal) => Waited::Refused,
        _ => Waited::Fetched(fetched(&client, called, digest)),
    }
}

fn refuses_wait(refusal: &Refusal) -> bool {
    refusal.code() == ErrorCode::Validation && refusal.field(WAIT_FIELD).is_some()
}

fn asked_with(digest: Option<&str>, behind: &[String]) -> Value {
    let mut params = json!({ "behind": behind });
    if let Some(digest) = digest {
        params["digest"] = json!(digest);
    }
    params
}

fn fetched(client: &Client, called: Called, digest: Option<&str>) -> Fetched {
    match called {
        Err(_) => Fetched::Failed(unreachable(client.base(), TIMED_OUT)),
        Ok(Err(Error::Refused(refusal))) if refusal.key() == UNKNOWN => {
            Fetched::Failed(KeelError::with_key(ErrorCode::Peer, UNKNOWN))
        }
        Ok(Err(Error::Refused(refusal))) if refusal.key() == PENDING => {
            Fetched::Failed(KeelError::with_key(ErrorCode::Peer, ERROR_PENDING))
        }
        Ok(Err(error)) => Fetched::Failed(mapped(client.base(), error)),
        Ok(Ok(answer)) => {
            let wire = answer.data;
            let accepted = accept(
                wire.digest.as_deref(),
                wire.key.as_ref(),
                wire.zones.as_deref(),
                digest,
            )
            .map(|accepted| Answer {
                panel: panel_of(wire.panel.as_deref()),
                ..accepted
            });
            match accepted {
                Ok(answer) => Fetched::Answer(answer),
                Err(error) => Fetched::Failed(error),
            }
        }
    }
}

pub(crate) async fn settle(
    db: &Db,
    applier: &Applier,
    row: &primary::row::Model,
    fetched: Fetched,
    now: DateTime<Utc>,
) -> Result<()> {
    let outcome = match fetched {
        Fetched::Answer(answer) => match to_apply(db, row, answer).await? {
            Some(params) => applier.apply(&params).await,
            None => Ok(()),
        },
        Fetched::Failed(error) if error.key() == UNKNOWN && row.synced_at.is_none() => {
            Err(KeelError::with_key(ErrorCode::Peer, ERROR_NOT_ADDED))
        }
        Fetched::Failed(error) => Err(error),
    };
    match outcome {
        Ok(()) => synced(db, &row.id, now).await,
        Err(error) if error.code() == ErrorCode::NotFound && error.key() == NOT_FOUND => Ok(()),
        Err(error) => {
            stamp(db, STAMP_FAILED, &row.id, now, Some(stored_of(&error))).await?;
            Err(error)
        }
    }
}

pub(crate) async fn to_apply(
    db: &Db,
    row: &primary::row::Model,
    answer: Answer,
) -> Result<Option<PrimaryApply>> {
    match answer {
        Answer {
            digest,
            full: Some(full),
            panel,
        } => pulled(row, digest, full, panel).map(Some),
        Answer {
            full: None, panel, ..
        } => {
            if row.panel == panel && !primary::releasable(db, &row.id).await? {
                return Ok(None);
            }
            Ok(Some(PrimaryApply {
                panel,
                ..change(row, Change::Judged)?
            }))
        }
    }
}

pub(crate) async fn synced(db: &Db, id: &str, now: DateTime<Utc>) -> Result<()> {
    stamp(db, STAMP_SYNCED, id, now, None).await
}

pub(crate) fn accept(
    digest: Option<&str>,
    key: Option<&ApplyKey>,
    zones: Option<&[ApplyZone]>,
    sent: Option<&str>,
) -> Result<Answer> {
    let digest = match digest {
        Some(digest) if is_digest(digest) => digest.to_owned(),
        other => return Err(refused("digest", other.unwrap_or_default())),
    };
    let (key, zones) = match (key, zones) {
        (None, None) if sent == Some(digest.as_str()) => {
            return Ok(Answer {
                digest,
                full: None,
                panel: None,
            });
        }
        (None, None) => return Err(refused("digest", &digest)),
        (None, Some(_)) => return Err(refused("key", "")),
        (Some(_), None) => return Err(refused("zones", "")),
        (Some(key), Some(zones)) => (key, zones),
    };
    let name: KeyName = key
        .name
        .parse()
        .map_err(|_| refused("key.name", &key.name))?;
    if key.algorithm != ALGORITHM {
        return Err(refused("key.algorithm", &key.algorithm));
    }
    let secret = TsigSecret::decode(&key.secret, &LINKED)
        .ok_or_else(|| KeelError::peer(ERROR_ANSWER).param("field", "key.secret"))?;
    if zones.len() > MAX_ZONES {
        return Err(refused("zones", &zones.len().to_string()));
    }
    let mut seen = HashSet::with_capacity(zones.len());
    let mut kept = Vec::with_capacity(zones.len());
    for (index, zone) in zones.iter().enumerate() {
        if !replica::is_name(&zone.name) || !seen.insert(zone.name.as_str()) {
            return Err(refused(&format!("zones[{index}].name"), &zone.name));
        }
        if let Some(serial) = zone.serial
            && !(0..=SERIAL_MAX).contains(&serial)
        {
            return Err(refused(
                &format!("zones[{index}].serial"),
                &serial.to_string(),
            ));
        }
        kept.push((zone.name.clone(), zone.serial));
    }
    kept.sort();
    Ok(Answer {
        digest,
        full: Some(Full {
            key: name,
            secret,
            zones: kept,
        }),
        panel: None,
    })
}

pub(crate) fn panel_of(panel: Option<&str>) -> Option<String> {
    panel
        .filter(|panel| secondary::is_panel(panel))
        .map(str::to_owned)
}

fn pulled(
    row: &primary::row::Model,
    digest: String,
    full: Full,
    panel: Option<String>,
) -> Result<PrimaryApply> {
    Ok(PrimaryApply {
        asked: row.digest.clone(),
        count: Some(full.zones.len()),
        digest: Some(digest),
        key: Some(ApplyKey {
            name: full.key.as_str().to_owned(),
            algorithm: ALGORITHM.to_owned(),
            secret: full.secret.text(),
        }),
        zones: Some(
            full.zones
                .into_iter()
                .map(|(name, serial)| ApplyZone { name, serial })
                .collect(),
        ),
        panel,
        ..change(row, Change::Pulled)?
    })
}

fn change(row: &primary::row::Model, change: Change) -> Result<PrimaryApply> {
    Ok(PrimaryApply {
        id: row.id.parse().map_err(|_| primary::stored(&row.id))?,
        change,
        asked: None,
        count: None,
        digest: None,
        key: None,
        zones: None,
        panel: None,
    })
}

pub(crate) fn linked_of(row: &primary::row::Model) -> Result<Id> {
    row.peer_id
        .as_deref()
        .and_then(|peer| peer.parse().ok())
        .ok_or_else(|| primary::stored(&row.id))
}

fn client_of(link: &PeerLink) -> Result<Client> {
    client_within(link, ANSWER_LIMIT)
}

pub(crate) fn client_within(link: &PeerLink, answer_limit: usize) -> Result<Client> {
    client_for(link, answer_limit, TIMEOUT)
}

fn client_for(link: &PeerLink, answer_limit: usize, timeout: Duration) -> Result<Client> {
    let credential = Credential::peer(link.token.expose()).map_err(invalid)?;
    Client::builder(&link.url)
        .credential(credential)
        .timeout(timeout)
        .connect_timeout(CONNECT_TIMEOUT)
        .attempts(1)
        .answer_limit(answer_limit)
        .build()
        .map_err(invalid)
}

pub(crate) fn mapped(base: &str, error: Error) -> KeelError {
    match error {
        Error::Refused(refusal) => KeelError::peer(ERROR_REFUSED)
            .param("url", base)
            .param("status", refusal.status)
            .param("key", plain_key(refusal.key()))
            .param("function", PULL),
        Error::Transport { reason, .. } => unreachable(base, &reason),
        Error::Answer { status, reason, .. } => KeelError::peer(ERROR_UNEXPECTED)
            .param("url", base)
            .param("status", status)
            .param("reason", cap(&reason, VALUE_CAP)),
        other => invalid(other),
    }
}

async fn stamp(
    db: &Db,
    sql: &str,
    id: &str,
    now: DateTime<Utc>,
    error: Option<(String, Map<String, Value>)>,
) -> Result<()> {
    let mut values: Vec<keel::sdk::sea_orm::Value> = vec![id.into(), now.into()];
    if let Some((key, params)) = error {
        values.push(key.into());
        values.push((!params.is_empty()).then_some(Value::Object(params)).into());
    }
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        values,
    ))
    .await?;
    Ok(())
}

fn stored_of(error: &KeelError) -> (String, Map<String, Value>) {
    error
        .to_call_error()
        .fields
        .into_iter()
        .find_map(|field| field.key.map(|key| (key, field.params)))
        .unwrap_or_else(|| (error.key().to_owned(), error.params().clone()))
}

fn refused(field: &str, value: &str) -> KeelError {
    KeelError::peer(ERROR_ANSWER)
        .param("field", field)
        .param("value", cap(value, VALUE_CAP))
}

pub(crate) fn unreachable(base: &str, reason: &str) -> KeelError {
    KeelError::peer(ERROR_UNREACHABLE)
        .param("url", base)
        .param("reason", cap(reason, VALUE_CAP))
}

fn invalid(error: Error) -> KeelError {
    KeelError::internal(ERROR_CLIENT).param("reason", cap(&error.to_string(), VALUE_CAP))
}

fn is_digest(text: &str) -> bool {
    text.len() == DIGEST_LEN
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn plain_key(key: &str) -> String {
    let plain = key.len() <= KEY_CAP
        && key.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        });
    if plain {
        key.to_owned()
    } else {
        ERROR_REFUSED.to_owned()
    }
}

pub(crate) fn cap(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    const DIGEST: &str = "9f2c000000000000000000000000000000000000000000000000000000000000";

    fn key(secret: &str) -> ApplyKey {
        ApplyKey {
            name: "keel-01j9q3w6b1r8n5x2k4t7m0v9z3".to_owned(),
            algorithm: ALGORITHM.to_owned(),
            secret: secret.to_owned(),
        }
    }

    fn refusal(answer: Result<Answer>) -> KeelError {
        match answer {
            Ok(_) => panic!("the answer was taken"),
            Err(error) => error,
        }
    }

    fn zone(name: &str, serial: Option<i64>) -> ApplyZone {
        ApplyZone {
            name: name.to_owned(),
            serial,
        }
    }

    #[test]
    fn an_answer_is_taken_whole_or_refused_naming_the_value_but_never_the_secret() {
        let secret = STANDARD.encode([7u8; 32]);
        let zones = [zone("b.org", Some(2_026_122_201)), zone("a.org", None)];
        let Ok(Answer {
            full: Some(full), ..
        }) = accept(Some(DIGEST), Some(&key(&secret)), Some(&zones), None)
        else {
            panic!("a valid answer is taken whole");
        };
        assert_eq!(
            full.zones,
            [
                ("a.org".to_owned(), None),
                ("b.org".to_owned(), Some(2_026_122_201))
            ]
        );
        assert!(matches!(
            accept(Some(DIGEST), None, None, Some(DIGEST)),
            Ok(Answer { full: None, .. })
        ));
        let field = |error: KeelError| {
            assert_eq!(error.key(), ERROR_ANSWER);
            error.params()["field"].as_str().map(str::to_owned)
        };
        assert_eq!(
            field(refusal(accept(Some(DIGEST), None, None, None))).as_deref(),
            Some("digest")
        );
        assert_eq!(
            field(refusal(accept(
                Some("9F2C"),
                Some(&key(&secret)),
                Some(&zones),
                None
            )))
            .as_deref(),
            Some("digest")
        );
        for bad in [
            vec![zone("a.org", None), zone("a.org", None)],
            vec![zone("A.org", None)],
            vec![zone("a.org.", None)],
            vec![zone("a org", None)],
        ] {
            let error = refusal(accept(Some(DIGEST), Some(&key(&secret)), Some(&bad), None));
            assert!(field(error).is_some_and(|path| path.ends_with(".name")));
        }
        let serial = [zone("a.org", Some(SERIAL_MAX + 1))];
        assert_eq!(
            field(refusal(accept(
                Some(DIGEST),
                Some(&key(&secret)),
                Some(&serial),
                None
            )))
            .as_deref(),
            Some("zones[0].serial")
        );
        let many: Vec<ApplyZone> = (0..=MAX_ZONES)
            .map(|index| zone(&format!("z{index}.org"), None))
            .collect();
        assert_eq!(
            field(refusal(accept(
                Some(DIGEST),
                Some(&key(&secret)),
                Some(&many),
                None
            )))
            .as_deref(),
            Some("zones")
        );
        let mut other = key(&secret);
        other.algorithm = "hmac-md5".to_owned();
        assert_eq!(
            field(refusal(accept(
                Some(DIGEST),
                Some(&other),
                Some(&zones),
                None
            )))
            .as_deref(),
            Some("key.algorithm")
        );
        let mut named = key(&secret);
        named.name = "keel-01J9Q3W6B1R8N5X2K4T7M0V9Z3".to_owned();
        assert_eq!(
            field(refusal(accept(
                Some(DIGEST),
                Some(&named),
                Some(&zones),
                None
            )))
            .as_deref(),
            Some("key.name")
        );
        for wrong in [
            STANDARD.encode([7u8; 31]),
            format!("{secret} "),
            "!!".repeat(22),
        ] {
            let error = refusal(accept(Some(DIGEST), Some(&key(&wrong)), Some(&zones), None));
            assert!(!error.to_string().contains(&wrong), "{error}");
            assert_eq!(field(error).as_deref(), Some("key.secret"));
        }
    }

    #[test]
    fn a_replica_not_asked_keeps_what_it_had_and_one_silent_loses_its_copy() {
        let row = |id: &str| replica::row::Model {
            id: id.to_owned(),
            primary_id: "01J9Q3W6B1R8N5X2K4T7M0V9Z4".to_owned(),
            name: format!("{}.org", id.to_ascii_lowercase()),
            serial: Some(7),
            loaded: Some(7),
            behind_since: None,
            state: replica::ACTIVE.to_owned(),
            error: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let (unasked, silent, same) = (row("U"), row("S"), row("A"));
        let asked = [(&unasked, Some(7)), (&silent, Some(7)), (&same, Some(7))];
        let replies = [Reply::Unasked, Reply::Silent, Reply::Answered(Some(7))];
        assert_eq!(
            changes(&asked, &replies),
            [json!({ "id": "S", "serial": 7, "loaded": null, "behind": true })]
        );
    }

    #[test]
    fn a_panel_is_a_lower_case_host_or_an_address_and_anything_else_is_dropped() {
        for kept in [
            "keel-panel.globalart.hu",
            "203.0.113.5",
            "2001:db8::5",
            &format!(
                "{}.{}.{}.{}",
                "a".repeat(63),
                "b".repeat(63),
                "c".repeat(63),
                "d".repeat(61)
            ),
        ] {
            assert_eq!(panel_of(Some(kept)).as_deref(), Some(kept));
        }
        assert_eq!(panel_of(None), None);
        for dropped in [
            "Keel-Panel.globalart.hu",
            "localhost",
            "https://keel-panel.globalart.hu",
            "keel-panel.globalart.hu:8443",
            "fe80::1%eth0",
            "keel panel.example",
            "<b>x</b>.example",
            "",
            &format!(
                "{}.{}.{}.{}",
                "a".repeat(63),
                "b".repeat(63),
                "c".repeat(63),
                "d".repeat(62)
            ),
        ] {
            assert_eq!(panel_of(Some(dropped)), None, "{dropped}");
        }
    }

    fn told(error: &KeelError) {
        let text = include_str!("../i18n/en.json");
        let missing = keel_testkit::unfilled(text, error.key(), error.params());
        assert!(
            missing.is_none_or(|missing| missing.is_empty()),
            "{error:?}"
        );
    }

    #[test]
    fn an_answer_outside_the_contract_names_the_address_the_status_and_the_reason() {
        let error = mapped(
            "https://ns.example.net",
            Error::Answer {
                url: "https://ns.example.net/api/v1/x".to_owned(),
                status: 502,
                reason: "the body is not an envelope".to_owned(),
            },
        );
        assert_eq!(error.key(), "dns.primary.error.unexpected");
        assert_eq!(
            Value::Object(error.params().clone()),
            json!({
                "url": "https://ns.example.net",
                "status": 502,
                "reason": "the body is not an envelope",
            })
        );
        told(&error);
    }

    #[test]
    fn a_refusal_relays_a_plain_key_alone() {
        assert_eq!(
            plain_key("dns.secondary.error.link"),
            "dns.secondary.error.link"
        );
        for odd in ["", "Dns.error", "a..b", "a b", "x".repeat(101).as_str()] {
            assert_eq!(plain_key(odd), ERROR_REFUSED, "{odd:?}");
        }
    }
}
