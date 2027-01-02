use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};

use crate::api::{HostingUser, HostingUsers};
use crate::confirm::{MISSING, TAKEN};
use crate::user;

const FIRST_PERSON: u32 = 1000;
const NOBODIES: [u32; 2] = [65534, 65535];

pub(crate) struct Lookup;

#[async_trait]
impl HostingUsers for Lookup {
    async fn get(&self, db: &Db, id: &Id) -> Result<Option<HostingUser>> {
        user::Entity::find_by_id(id.to_string())
            .one(db)
            .await?
            .map(hosting_user)
            .transpose()
    }

    async fn named(&self, db: &Db, name: &str) -> Result<Option<HostingUser>> {
        user::Entity::find()
            .filter(user::Column::Name.eq(name))
            .one(db)
            .await?
            .map(hosting_user)
            .transpose()
    }

    async fn sole(&self, db: &Db, scope: &AccountScope) -> Result<Option<HostingUser>> {
        let mut rows = scope
            .apply(user::Entity::find())
            .order_by_asc(user::Column::Id)
            .limit(2)
            .all(db)
            .await?;
        if rows.len() == 1 {
            rows.pop().map(hosting_user).transpose()
        } else {
            Ok(None)
        }
    }

    async fn unconfirmed(&self, db: &Db) -> Result<Vec<HostingUser>> {
        all(db, user::not_compared()).await
    }

    async fn absent(&self, db: &Db) -> Result<Vec<HostingUser>> {
        let absent = Condition::all()
            .add(user::Column::State.eq(user::STATE_ERROR))
            .add(user::Column::Error.is_in([MISSING, TAKEN]));
        all(db, absent).await
    }

    async fn uids(&self, db: &Db) -> Result<BTreeMap<Id, BTreeSet<u32>>> {
        let standing = user::Entity::find()
            .select_only()
            .column(user::Column::AccountId)
            .column(user::Column::Uid)
            .filter(user::Column::State.eq(user::STATE_ACTIVE))
            .filter(user::Column::Confirmed.eq(true))
            .filter(user::Column::Uid.is_not_null())
            .filter(user::not_refused())
            .into_tuple::<(String, i64)>()
            .all(db)
            .await?;
        by_account(standing)
    }

    async fn homes(&self, db: &Db) -> Result<BTreeMap<String, String>> {
        Ok(user::Entity::find()
            .select_only()
            .column(user::Column::Id)
            .column(user::Column::Home)
            .filter(user::Column::Home.is_not_null())
            .into_tuple::<(String, String)>()
            .all(db)
            .await?
            .into_iter()
            .collect())
    }
}

fn by_account(standing: Vec<(String, i64)>) -> Result<BTreeMap<Id, BTreeSet<u32>>> {
    let mut owners: BTreeMap<u32, BTreeSet<Id>> = BTreeMap::new();
    for (account, uid) in standing {
        let person = u32::try_from(uid)
            .ok()
            .filter(|uid| *uid >= FIRST_PERSON && !NOBODIES.contains(uid));
        let Some(person) = person else {
            tracing::warn!(
                account,
                uid,
                "a hosting user has a uid of the system; it is told to nobody"
            );
            continue;
        };
        owners
            .entry(person)
            .or_default()
            .insert(account_id(&account)?);
    }
    let mut accounts: BTreeMap<Id, BTreeSet<u32>> = BTreeMap::new();
    for (uid, holders) in owners {
        if holders.len() > 1 {
            tracing::warn!(
                uid,
                "hosting users of several accounts have one uid; it is told to nobody"
            );
            continue;
        }
        for account in holders {
            accounts.entry(account).or_default().insert(uid);
        }
    }
    Ok(accounts)
}

fn account_id(account: &str) -> Result<Id> {
    account
        .parse()
        .map_err(|_| KeelError::internal("hosting.user.error.account").param("account", account))
}

async fn all(db: &Db, filter: Condition) -> Result<Vec<HostingUser>> {
    user::Entity::find()
        .filter(filter)
        .order_by_asc(user::Column::Id)
        .all(db)
        .await?
        .into_iter()
        .map(hosting_user)
        .collect()
}

fn hosting_user(row: user::Model) -> Result<HostingUser> {
    let usable = user::usable(&row);
    let id = row
        .id
        .parse()
        .map_err(|_| KeelError::internal("hosting.user.error.id").param("id", row.id.as_str()))?;
    let account = account_id(&row.account_id)?;
    Ok(HostingUser {
        id,
        account,
        name: row.name,
        home: row.home.filter(|_| usable),
        confirmed: row.confirmed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uid_is_told_for_the_one_account_that_has_it_and_never_for_two() {
        let [one, other] = [Id::generate(), Id::generate()];
        let row = |account: Id, uid: i64| (account.to_string(), uid);
        let told = by_account(vec![
            row(one, 1000),
            row(one, 1001),
            row(one, 1002),
            row(other, 1002),
            row(other, 999),
            row(other, 0),
            row(other, 65534),
            row(other, 65535),
            row(other, i64::from(u32::MAX) + 1001),
            row(other, 1003),
            row(other, 1003),
        ])
        .expect("the uids");
        let expected = BTreeMap::from([
            (one, BTreeSet::from([1000, 1001])),
            (other, BTreeSet::from([1003])),
        ]);
        assert_eq!(told, expected);
        assert!(by_account(vec![("nobody".to_owned(), 1000)]).is_err());
    }
}
