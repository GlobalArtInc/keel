use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

use crate::host::EXISTS;
use crate::user;

pub(crate) const SIGN_IN: &str = "login";
pub(crate) const NO_SIGN_IN: &str = "none";
pub(crate) const PROBLEM_EXISTS: &str = "exists";
pub(crate) const PROBLEM_POLICY: &str = "policy";
pub(crate) const PROBLEM_FAILED: &str = "failed";
const HOST_POLICY: &str = "host.error.policy";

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
    comment: Option<String>,
    uid: Option<i64>,
    home: Option<String>,
    shell: bool,
    state: String,
    error: Option<String>,
    problem: Option<String>,
    sign_in: String,
    principal_id: Option<String>,
    own_account: bool,
    created_at: keel::sdk::chrono::DateTime<keel::sdk::chrono::Utc>,
    updated_at: keel::sdk::chrono::DateTime<keel::sdk::chrono::Utc>,
}

pub(crate) struct Rows;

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
        let caller = call.principal().account_id.to_string();
        let root = Id::ROOT_ACCOUNT.to_string();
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
                    UserRow::of(row, own_account)
                })
                .collect(),
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
        })
    }
}

impl UserRow {
    fn of(row: user::Model, own_account: bool) -> Self {
        Self {
            problem: row.error.as_deref().map(problem_of).map(str::to_owned),
            sign_in: if row.principal_id.is_some() {
                SIGN_IN
            } else {
                NO_SIGN_IN
            }
            .to_owned(),
            own_account,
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

fn problem_of(key: &str) -> &'static str {
    match key {
        EXISTS => PROBLEM_EXISTS,
        HOST_POLICY => PROBLEM_POLICY,
        _ => PROBLEM_FAILED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_error_key_turns_into_a_word_of_the_list() {
        assert_eq!(problem_of(EXISTS), PROBLEM_EXISTS);
        assert_eq!(problem_of(HOST_POLICY), PROBLEM_POLICY);
        assert_eq!(problem_of("host.error.exec_failed"), PROBLEM_FAILED);
        assert_eq!(problem_of("host.error.timeout"), PROBLEM_FAILED);
    }
}
