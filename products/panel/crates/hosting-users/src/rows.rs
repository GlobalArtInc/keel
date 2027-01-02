use std::collections::BTreeMap;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::system::{Reach, ReachCaller, SignInReach};

use crate::api::{FIGURE_DATABASES, FIGURE_SITES, FIGURES, HostNaming, HostingUserFigure};
use crate::confirm::{MISSING, TAKEN};
use crate::host::EXISTS;
use crate::user;

pub(crate) const SIGN_IN: &str = "login";
pub(crate) const NO_SIGN_IN: &str = "none";
pub(crate) const PROBLEM_EXISTS: &str = "exists";
pub(crate) const PROBLEM_POLICY: &str = "policy";
pub(crate) const PROBLEM_FAILED: &str = "failed";
pub(crate) const PROBLEM_MISSING: &str = "missing";
pub(crate) const PROBLEM_UNCONFIRMED: &str = "unconfirmed";
pub(crate) const PROBLEM_NOT_LOCKED: &str = "not_locked";
pub(crate) const PROBLEM_NOT_UNLOCKED: &str = "not_unlocked";
pub(crate) const HOST_POLICY: &str = "host.error.policy";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingUserRow",
    rename_all = "camelCase"
)]
pub(crate) struct UserRow {
    id: String,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    account_id: String,
    name: String,
    full_name: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    comment: Option<String>,
    uid: Option<i64>,
    home: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    shell: bool,
    state: String,
    error: Option<String>,
    problem: Option<String>,
    sign_in: String,
    principal_id: Option<String>,
    can_set_password: bool,
    can_enter: bool,
    own_account: bool,
    retryable: Option<bool>,
    site_count: Option<u64>,
    database_count: Option<u64>,
    created_at: keel::sdk::chrono::DateTime<keel::sdk::chrono::Utc>,
    updated_at: keel::sdk::chrono::DateTime<keel::sdk::chrono::Utc>,
}

const NOT_AN_ID: &str = "hosting.user.error.id";
const NOT_A_PRINCIPAL: &str = "hosting.user.error.principal_id";
const UNKNOWN_FIGURE: &str = "hosting.user.error.figure";

#[derive(Default)]
pub(crate) struct Figures {
    known: OnceLock<Vec<HostingUserFigure>>,
}

impl Figures {
    pub(crate) fn fill<'a>(
        &self,
        figures: impl IntoIterator<Item = &'a HostingUserFigure>,
    ) -> Result<()> {
        let mut known: Vec<HostingUserFigure> = Vec::new();
        for figure in figures {
            if !FIGURES.contains(&figure.key()) {
                return Err(KeelError::internal(UNKNOWN_FIGURE).param("figure", figure.key()));
            }
            if known.iter().any(|other| other.key() == figure.key()) {
                return Err(KeelError::internal(UNKNOWN_FIGURE).param("figure", figure.key()));
            }
            known.push(figure.clone());
        }
        if self.known.set(known).is_err() {
            tracing::warn!("the figures of the user list were filled twice; the first set stands");
        }
        Ok(())
    }

    pub(crate) async fn of(
        &self,
        db: &Db,
        ids: &[Id],
    ) -> Result<BTreeMap<&'static str, BTreeMap<Id, u64>>> {
        let mut counted = BTreeMap::new();
        if ids.is_empty() {
            return Ok(counted);
        }
        for figure in self.known.get().map(Vec::as_slice).unwrap_or_default() {
            counted.insert(figure.key(), figure.counted(db, ids).await?);
        }
        Ok(counted)
    }
}

pub(crate) struct Rows(pub(crate) Arc<Figures>);

#[async_trait]
impl ListSource for Rows {
    type Row = UserRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<UserRow>> {
        let page = fetch_page(call.account_scope().apply(user::Entity::find()), call, spec).await?;
        let accounts: Vec<String> = page.data.iter().map(|row| row.account_id.clone()).collect();
        let counts: BTreeMap<String, i64> = if accounts.is_empty() {
            BTreeMap::new()
        } else {
            user::Entity::find()
                .select_only()
                .column(user::Column::AccountId)
                .column_as(user::Column::Id.count(), "users")
                .filter(user::Column::AccountId.is_in(accounts))
                .group_by(user::Column::AccountId)
                .into_tuple::<(String, i64)>()
                .all(call.db())
                .await?
                .into_iter()
                .collect()
        };
        let ids = page
            .data
            .iter()
            .map(|row| {
                row.id
                    .parse::<Id>()
                    .map_err(|_| KeelError::internal(NOT_AN_ID).param("id", row.id.as_str()))
            })
            .collect::<Result<Vec<_>>>()?;
        let figures = self.0.of(call.db(), &ids).await?;
        let reach = reach_of(call, &page.data).await?;
        let caller = call.principal().account_id.to_string();
        let root = Id::ROOT_ACCOUNT.to_string();
        let masked = masks(call).await?;
        let now = call.require::<dyn Clock>()?.now();
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| {
                    let sole = counts.get(&row.account_id) == Some(&1);
                    let own_account = sole
                        && row.principal_id.is_some()
                        && row.account_id != caller
                        && row.account_id != root;
                    let figure = |key: &str| {
                        figures.get(key).map(|counts| {
                            row.id
                                .parse::<Id>()
                                .ok()
                                .and_then(|id| counts.get(&id).copied())
                                .unwrap_or(0)
                        })
                    };
                    let sites = figure(FIGURE_SITES);
                    let databases = figure(FIGURE_DATABASES);
                    let reached = row
                        .principal_id
                        .as_deref()
                        .and_then(|principal| principal.parse::<Id>().ok())
                        .and_then(|principal| reach.get(&principal).copied())
                        .unwrap_or_default();
                    let retryable = user::waits_for_retry(&row, now);
                    let mut line = UserRow::of(shown(row, masked), own_account);
                    line.retryable = Some(retryable);
                    line.site_count = sites;
                    line.database_count = databases;
                    line.can_set_password = reached.password;
                    line.can_enter = reached.enter;
                    line
                })
                .collect(),
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

impl UserRow {
    fn of(row: user::Model, own_account: bool) -> Self {
        Self {
            problem: problem(&row).map(str::to_owned),
            sign_in: if row.principal_id.is_some() {
                SIGN_IN
            } else {
                NO_SIGN_IN
            }
            .to_owned(),
            own_account,
            can_set_password: false,
            can_enter: false,
            retryable: None,
            site_count: None,
            database_count: None,
            id: row.id,
            account_id: row.account_id,
            name: row.name,
            full_name: row.full_name,
            comment: row.comment,
            uid: row.uid,
            home: row.home,
            shell: row.shell,
            state: row.state,
            error: row.error,
            principal_id: row.principal_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

pub(crate) async fn reach_of<P>(
    call: &Call<P>,
    rows: &[user::Model],
) -> Result<BTreeMap<Id, Reach>> {
    let principals = rows
        .iter()
        .filter_map(|row| row.principal_id.as_deref())
        .map(|principal| {
            principal
                .parse::<Id>()
                .map_err(|_| KeelError::internal(NOT_A_PRINCIPAL).param("principal", principal))
        })
        .collect::<Result<Vec<_>>>()?;
    if principals.is_empty() {
        return Ok(BTreeMap::new());
    }
    call.require::<dyn SignInReach>()?
        .reach(ReachCaller::of(call), &principals, call.db())
        .await
}

pub(crate) async fn masks<P>(call: &Call<P>) -> Result<bool> {
    if call.principal().level >= Level::Admin {
        return Ok(false);
    }
    Ok(call.require::<dyn HostNaming>()?.naming().await.is_bare())
}

pub(crate) fn shown(mut row: user::Model, masked: bool) -> user::Model {
    if masked && row.error.as_deref() == Some(HOST_POLICY) {
        row.error = Some(EXISTS.to_owned());
    }
    row
}

pub(crate) fn problem(row: &user::Model) -> Option<&'static str> {
    if let Some(key) = row.error.as_deref() {
        return Some(problem_of(key));
    }
    if user::uncompared(row) {
        return Some(PROBLEM_UNCONFIRMED);
    }
    match row.state.as_str() {
        user::STATE_SUSPENDED if row.behind => Some(PROBLEM_NOT_LOCKED),
        user::STATE_ACTIVE if row.behind => Some(PROBLEM_NOT_UNLOCKED),
        _ => None,
    }
}

fn problem_of(key: &str) -> &'static str {
    match key {
        EXISTS | TAKEN => PROBLEM_EXISTS,
        HOST_POLICY => PROBLEM_POLICY,
        MISSING => PROBLEM_MISSING,
        _ => PROBLEM_FAILED,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel::sdk::sea_orm::DatabaseConnection;
    use keel::sdk::tokio;

    use crate::api::FigureSource;

    use super::*;

    struct Counted(Arc<AtomicUsize>, u64);

    #[async_trait]
    impl FigureSource for Counted {
        async fn counted(&self, _: &Db, users: &[Id]) -> Result<BTreeMap<Id, u64>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(users.iter().map(|user| (*user, self.1)).collect())
        }
    }

    fn figure(key: &'static str, asked: &Arc<AtomicUsize>, each: u64) -> HostingUserFigure {
        HostingUserFigure::new(key, Arc::new(Counted(Arc::clone(asked), each)))
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_page_asks_every_figure_once_for_all_its_users_and_a_missing_figure_is_missing() {
        let asked = Arc::new(AtomicUsize::new(0));
        let figures = Figures::default();
        figures
            .fill([&figure(FIGURE_SITES, &asked, 4)])
            .expect("a known figure");
        let db = Db::from_connection(DatabaseConnection::Disconnected);
        let ids: Vec<Id> = (0..3).map(|_| Id::generate()).collect();
        let counted = figures.of(&db, &ids).await.expect("the figures");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(counted.keys().copied().collect::<Vec<_>>(), [FIGURE_SITES]);
        assert_eq!(counted[FIGURE_SITES].len(), 3);
        assert!(!counted.contains_key(FIGURE_DATABASES));
        assert!(
            figures
                .of(&db, &[])
                .await
                .expect("an empty page")
                .is_empty()
        );
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(
            Figures::default()
                .of(&db, &ids)
                .await
                .expect("none")
                .is_empty()
        );
    }

    struct Reached(Arc<AtomicUsize>, std::sync::Mutex<Vec<Id>>);

    #[async_trait]
    impl SignInReach for Reached {
        async fn reach(
            &self,
            _: ReachCaller<'_>,
            principals: &[Id],
            _: &Db,
        ) -> Result<BTreeMap<Id, Reach>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            self.1
                .lock()
                .expect("the asked ids")
                .extend_from_slice(principals);
            Ok(principals
                .iter()
                .map(|id| {
                    (
                        *id,
                        Reach {
                            password: true,
                            enter: false,
                        },
                    )
                })
                .collect())
        }

        async fn password_set_at(
            &self,
            _: ReachCaller<'_>,
            _: Id,
            _: &Db,
        ) -> Result<Option<keel::sdk::system::PasswordMoment>> {
            Ok(None)
        }
    }

    fn linked(principal: Option<Id>) -> user::Model {
        user::Model {
            id: Id::generate().to_string(),
            account_id: Id::generate().to_string(),
            name: "test".to_owned(),
            uid: None,
            home: None,
            shell: false,
            state: user::STATE_ACTIVE.to_owned(),
            error: None,
            on_host: Some(true),
            confirmed: true,
            behind: false,
            principal_id: principal.map(|id| id.to_string()),
            full_name: None,
            comment: None,
            created_at: keel::sdk::chrono::DateTime::UNIX_EPOCH,
            updated_at: keel::sdk::chrono::DateTime::UNIX_EPOCH,
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_page_asks_the_reach_once_for_the_rows_with_a_sign_in_and_an_empty_one_not_at_all() {
        use keel::sdk::runtime::{CallBuilder, Services};
        use keel::types::{Scope, Via};

        let caller = Principal {
            id: Id::generate(),
            login: "admin".to_owned(),
            level: Level::Admin,
            account_id: Id::ROOT_ACCOUNT,
            role: "owner".to_owned(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "en".to_owned(),
            grants: BTreeMap::new(),
        };
        let asked = Arc::new(AtomicUsize::new(0));
        let reach = Arc::new(Reached(
            Arc::clone(&asked),
            std::sync::Mutex::new(Vec::new()),
        ));
        let mut services = Services::new();
        services.provide::<dyn SignInReach>(reach.clone());
        let handle = CallBuilder::new(caller.clone(), "req-1")
            .services(Arc::new(services))
            .read(DatabaseConnection::Disconnected);
        let call = handle.call(json!({}));
        let (first, second) = (Id::generate(), Id::generate());
        let page = [linked(Some(first)), linked(None), linked(Some(second))];
        let answered = reach_of(&call, &page).await.expect("the reach of the page");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(*reach.1.lock().expect("the asked ids"), [first, second]);
        assert_eq!(answered.len(), 2);
        let bare = CallBuilder::new(caller, "req-2").read(DatabaseConnection::Disconnected);
        let without = bare.call(json!({}));
        assert!(
            reach_of(&without, &[linked(None)])
                .await
                .expect("a page without a sign-in asks nobody")
                .is_empty()
        );
        assert_eq!(
            reach_of(&without, &page).await.unwrap_err().key(),
            "keel.error.service_missing"
        );
        let broken = user::Model {
            principal_id: Some("not an id".to_owned()),
            ..linked(None)
        };
        assert_eq!(
            reach_of(&call, &[broken]).await.unwrap_err().key(),
            NOT_A_PRINCIPAL
        );
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_figure_the_list_does_not_know_or_gets_twice_is_refused_at_start() {
        let asked = Arc::new(AtomicUsize::new(0));
        let known = figure(FIGURE_DATABASES, &asked, 1);
        assert!(Figures::default().fill([&known]).is_ok());
        assert!(Figures::default().fill([&known, &known]).is_err());
        let error = Figures::default()
            .fill([&figure("quota", &asked, 1)])
            .unwrap_err();
        assert_eq!(error.key(), UNKNOWN_FIGURE);
    }

    #[test]
    fn a_policy_refusal_reads_as_a_taken_name_only_where_it_is_masked() {
        let row = user::Model {
            id: "01J".to_owned(),
            account_id: "01K".to_owned(),
            name: "test".to_owned(),
            uid: None,
            home: None,
            shell: false,
            state: user::STATE_ERROR.to_owned(),
            error: Some(HOST_POLICY.to_owned()),
            on_host: Some(false),
            confirmed: true,
            behind: false,
            principal_id: None,
            full_name: None,
            comment: None,
            created_at: keel::sdk::chrono::DateTime::UNIX_EPOCH,
            updated_at: keel::sdk::chrono::DateTime::UNIX_EPOCH,
        };
        assert_eq!(shown(row.clone(), true).error.as_deref(), Some(EXISTS));
        assert_eq!(
            shown(row.clone(), false).error.as_deref(),
            Some(HOST_POLICY)
        );
        let failed = user::Model {
            error: Some("host.error.exec_failed".to_owned()),
            ..row
        };
        assert_eq!(
            shown(failed, true).error.as_deref(),
            Some("host.error.exec_failed")
        );
    }

    #[test]
    fn a_state_the_host_did_not_take_yet_is_never_shown_alone() {
        let told = |state: &str, behind| {
            let row = user::Model {
                state: state.to_owned(),
                behind,
                ..linked(None)
            };
            problem(&row)
        };
        assert_eq!(told(user::STATE_SUSPENDED, true), Some(PROBLEM_NOT_LOCKED));
        assert_eq!(told(user::STATE_ACTIVE, true), Some(PROBLEM_NOT_UNLOCKED));
        assert_eq!(told(user::STATE_SUSPENDED, false), None);
        assert_eq!(told(user::STATE_ACTIVE, false), None);
    }

    #[test]
    fn a_stored_error_key_turns_into_a_word_of_the_list() {
        assert_eq!(problem_of(EXISTS), PROBLEM_EXISTS);
        assert_eq!(problem_of(TAKEN), PROBLEM_EXISTS);
        assert_eq!(problem_of(HOST_POLICY), PROBLEM_POLICY);
        assert_eq!(problem_of(MISSING), PROBLEM_MISSING);
        assert_eq!(problem_of("host.error.exec_failed"), PROBLEM_FAILED);
        assert_eq!(problem_of("host.error.timeout"), PROBLEM_FAILED);
        assert_eq!(problem_of("host.error.busy"), PROBLEM_FAILED);
    }
}
