use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::IntoCondition;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Statement,
};
use keel::sdk::system::Texts;
use keel_hosting_web::api::{DnsProvider, ZoneRecord};

use crate::component::{Standing, Survey};
use crate::key::{self, STATE_NEW, STATE_RETIRED, STATE_SIGNING};
use crate::ops::{KeyName, State};
use crate::records::{self, Pick};
use crate::signing::{Seen, Signing};
use crate::wiring::Reason;
use crate::{READ, domain, domains};

const GET: &str = "hosting.mail.key.get";
const KIND: &str = "RSA 2048";
const COMPONENTS: &str = "keel.component.list";
const UNFINISHED: &str = "hosting.mail.domain.notice.unfinished";
const UNFINISHED_TEXT: &str = "hosting.mail.domain.notice.unfinished_text";
const UNFINISHED_ASK: &str = "hosting.mail.domain.notice.unfinished_ask";
const UNFINISHED_OPEN: &str = "hosting.mail.domain.notice.open_components";
const SAVEPOINT: &str = "SAVEPOINT hosting_mail_withdrawal";
const RELEASE: &str = "RELEASE SAVEPOINT hosting_mail_withdrawal";
const ROLLBACK: &str = "ROLLBACK TO SAVEPOINT hosting_mail_withdrawal";
pub(crate) const SIGNING: &str = "signing";
pub(crate) const NEW: &str = "new";
pub(crate) const NONE: &str = "none";
pub(crate) const STOPPED: &str = "stopped";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingMailDomainRow",
    rename_all = "camelCase"
)]
pub(crate) struct DomainRow {
    #[serde(flatten)]
    domain: domain::Model,
    signing: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingMailKey",
    rename_all = "camelCase"
)]
struct Shown {
    selector: String,
    kind: String,
    state: String,
    created_at: DateTime<Utc>,
    published_at: Option<DateTime<Utc>>,
    seen_at: Option<DateTime<Utc>>,
    signing_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingMailKeys",
    rename_all = "camelCase"
)]
struct ShownKeys {
    keys: Vec<Shown>,
    signing: Option<String>,
    starts_by_itself: bool,
}

impl From<key::Model> for Shown {
    fn from(row: key::Model) -> Self {
        Self {
            selector: row.selector,
            kind: KIND.to_owned(),
            state: row.state,
            created_at: row.created_at,
            published_at: row.published_at,
            seen_at: row.seen_at,
            signing_at: row.signing_at,
        }
    }
}

pub(crate) struct Rows {
    pub(crate) signing: Arc<Signing>,
    pub(crate) survey: Arc<Survey>,
}

#[async_trait]
impl ListSource for Rows {
    type Row = DomainRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<DomainRow>> {
        let page = fetch_page(
            call.account_scope().apply(domain::Entity::find()),
            call,
            spec,
        )
        .await?;
        let ids: Vec<&str> = page.data.iter().map(|row| row.id.as_str()).collect();
        let mut states: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        if !ids.is_empty() {
            let held = key::Entity::find()
                .select_only()
                .column(key::Column::DomainId)
                .column(key::Column::State)
                .filter(key::Column::DomainId.is_in(ids))
                .filter(key::Column::State.ne(STATE_RETIRED))
                .into_tuple::<(String, String)>()
                .all(call.db())
                .await?;
            for (domain, state) in held {
                states.entry(domain).or_default().insert(state);
            }
        }
        let data: Vec<DomainRow> = {
            let seen = self.signing.seen();
            let nothing = BTreeSet::new();
            page.data
                .into_iter()
                .map(|domain| {
                    let held = states.get(&domain.id).unwrap_or(&nothing);
                    DomainRow {
                        signing: signing(&domain.id, held, &seen).map(str::to_owned),
                        domain,
                    }
                })
                .collect()
        };
        let has_keyless = data.iter().any(|row| row.signing.as_deref() == Some(NONE));
        let is_unfinished = has_keyless && self.survey.standing(call).await == Standing::Unfinished;
        let notice = if is_unfinished {
            Some(Box::new(unfinished(call)?))
        } else {
            page.notice
        };
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice,
            columns: page.columns,
        })
    }
}

fn unfinished<P>(call: &Call<P>) -> Result<Notice> {
    let texts = call.require::<dyn Texts>()?;
    let say = |key: &str| {
        texts
            .text(&call.principal().lang, key, &Value::Null)
            .unwrap_or_else(|| key.to_owned())
    };
    let notice = Notice::new(say(UNFINISHED)).tone(NoticeTone::Warning);
    Ok(if call.principal().level >= Level::Admin {
        notice
            .text(say(UNFINISHED_TEXT))
            .open(say(UNFINISHED_OPEN), COMPONENTS, [])
    } else {
        notice.text(say(UNFINISHED_ASK))
    })
}

fn signing(domain: &str, held: &BTreeSet<String>, seen: &Seen) -> Option<&'static str> {
    if held.contains(STATE_SIGNING) {
        seen.signs_for(domain)
            .map(|signs| if signs { SIGNING } else { STOPPED })
    } else if held.contains(STATE_NEW) {
        Some(NEW)
    } else {
        Some(NONE)
    }
}

fn is_ready_to_sign(state: &State) -> bool {
    state.running && state.listening && state.doubt.is_none()
}

fn confirmed(state: Option<&State>) -> Option<&'static str> {
    let state = state?;
    let doubt = state.doubt.as_ref().map(|doubt| doubt.reason);
    if doubt == Some(Reason::Unread) {
        None
    } else if is_ready_to_sign(state) {
        Some(SIGNING)
    } else {
        Some(STOPPED)
    }
}

pub(crate) fn get(signer: Arc<Signing>, survey: Arc<Survey>) -> FunctionDef {
    function::<Pick, ShownKeys>(GET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<domain::Entity>()
        .handler(move |call: Call<Pick>| {
            let signer = Arc::clone(&signer);
            let survey = Arc::clone(&survey);
            async move {
                let row = domains::held(&call, &call.params().id).await?;
                let keys = key::standing(call.db(), &row.id).await?;
                let held = keys.iter().map(|key| key.state.clone()).collect();
                let mut signing = signing(&row.id, &held, &signer.seen());
                let mut starts_by_itself = false;
                if signing == Some(SIGNING) {
                    signing = confirmed(signer.state().await.as_deref());
                } else if signing == Some(NEW) {
                    starts_by_itself = survey.standing(&call).await == Standing::Finished
                        && signer
                            .state()
                            .await
                            .as_deref()
                            .is_some_and(is_ready_to_sign);
                }
                Ok(ShownKeys {
                    keys: keys.into_iter().map(Shown::from).collect(),
                    signing: signing.map(str::to_owned),
                    starts_by_itself,
                })
            }
        })
}

pub(crate) async fn withdrawn<P: Send + Sync>(
    call: &Call<P>,
    going: impl IntoCondition,
) -> Result<Vec<KeyName>> {
    let tx = call.tx()?;
    let rows = domain::Entity::find()
        .filter(going.into_condition())
        .order_by_asc(domain::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut keys: BTreeMap<String, Vec<key::Model>> = BTreeMap::new();
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    for row in key::Entity::find()
        .filter(key::Column::DomainId.is_in(ids))
        .order_by_asc(key::Column::Id)
        .all(tx)
        .await?
    {
        keys.entry(row.domain_id.clone()).or_default().push(row);
    }
    let mut names = Vec::new();
    for row in &rows {
        let Some(held) = keys.get(&row.id) else {
            continue;
        };
        take_back(call, row, held).await?;
        names.extend(held.iter().map(|key| KeyName {
            domain: row.name.clone(),
            selector: key.selector.clone(),
        }));
    }
    Ok(names)
}

async fn take_back<P: Send + Sync>(
    call: &Call<P>,
    row: &domain::Model,
    held: &[key::Model],
) -> Result<()> {
    let tx = call.tx()?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        records::SERIALISE,
        [row.id.as_str().into()],
    ))
    .await?;
    let zone = domains::site_zone(call, row)?;
    let dns = call.require::<dyn DnsProvider>()?;
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    let records: Vec<ZoneRecord> = held
        .iter()
        .map(|key| records::signature(records::of(key)))
        .collect();
    tx.execute_unprepared(SAVEPOINT).await?;
    match dns.withdraw(&invoke, &zone, &records).await {
        Ok(_) => tx.execute_unprepared(RELEASE).await?,
        Err(error) => {
            tracing::warn!(
                domain = row.name,
                error = %error,
                "the DKIM record of a mail domain that goes is left in its zone; its key is removed, so the record proves nothing"
            );
            tx.execute_unprepared(ROLLBACK).await?
        }
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiring::Doubt;

    #[test]
    fn a_domain_is_said_to_sign_only_when_the_table_with_its_key_is_in_force() {
        let states = |states: &[&str]| states.iter().map(ToString::to_string).collect();
        let seen = |signs| {
            let mut seen = Seen::default();
            seen.signs = signs;
            seen
        };
        for (held, signs, expected) in [
            (vec![], Some(true), Some(NONE)),
            (vec![STATE_NEW], Some(true), Some(NEW)),
            (vec![STATE_NEW, STATE_SIGNING], Some(true), Some(SIGNING)),
            (vec![STATE_SIGNING], Some(false), Some(STOPPED)),
            (vec![STATE_SIGNING], None, None),
        ] {
            assert_eq!(
                signing("d1", &states(&held), &seen(signs)),
                expected,
                "{held:?} {signs:?}"
            );
        }
    }

    #[test]
    fn a_key_signs_only_with_a_signer_that_runs_and_is_trusted_and_nobody_guesses() {
        let state = |running, listening, doubt| State {
            running,
            listening,
            hostname: None,
            keys: Vec::new(),
            limited: Vec::new(),
            doubt,
        };
        let unread = Doubt {
            reason: Reason::Unread,
            detail: String::new(),
        };
        for (state, is_ready, word) in [
            (state(true, true, None), true, Some(SIGNING)),
            (state(false, true, None), false, Some(STOPPED)),
            (state(true, false, None), false, Some(STOPPED)),
            (
                state(true, true, Some(Doubt::marked())),
                false,
                Some(STOPPED),
            ),
            (state(true, true, Some(unread)), false, None),
        ] {
            assert_eq!(is_ready_to_sign(&state), is_ready);
            assert_eq!(confirmed(Some(&state)), word);
        }
        assert_eq!(confirmed(None), None);
    }
}
