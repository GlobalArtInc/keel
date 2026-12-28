use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::escape_like;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel_sdk::system::Backups;

use super::entity::{Column as Stored, Entity, Model};
use super::given::{Addressing, address_of, gib_of};
use super::reason::retold;
use super::shelf::Held;
use super::{
    CHECK, CREATE, DELETE, DOWN, EVENTS, FULL, GET, KEY, LIST, MANAGE, OPTIONS, PASSWORD, PREVIEW,
    Pick, UPDATE, WORKS, Words, copy, found,
};
use crate::backup::list as archives;

const LOCAL: &str = "local";
const S3: &str = "s3";
const IS_LOCAL: &str = "kind == 'local'";
const HAS_NO_KEY: &str = "!keyed";
const SEAL_ON: &str = "on";
const SEAL_OFF: &str = "off";
const MAX_OPTIONS: u32 = 100;

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorage",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    kind: &'static str,
    name: String,
    state: String,
    used: Option<i64>,
    limit: Option<i64>,
    copies: Option<u64>,
    sent_at: Option<DateTime<Utc>>,
    seal: &'static str,
    keyed: bool,
    place: String,
    error: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageForm",
    rename_all = "camelCase"
)]
struct Opened {
    id: String,
    name: String,
    endpoint: String,
    bucket: String,
    folder: String,
    access_key: String,
    region: String,
    addressing: Addressing,
    limit_gib: Option<i64>,
    storage_class: Option<String>,
    encrypt: bool,
    keyed: bool,
}

fn local(words: &Words, directory: String) -> Listed {
    Listed {
        id: LOCAL.to_owned(),
        kind: LOCAL,
        name: words.say("backup.storage.local", Value::Null),
        state: WORKS.to_owned(),
        used: None,
        limit: None,
        copies: None,
        sent_at: None,
        seal: LOCAL,
        keyed: false,
        place: directory,
        error: None,
    }
}

fn listed(row: Model) -> Listed {
    Listed {
        place: format!("{} · {}", row.bucket, address_of(&row.endpoint)),
        id: row.id,
        kind: S3,
        name: row.name,
        state: row.state,
        used: None,
        limit: row.limit_bytes,
        copies: None,
        sent_at: None,
        seal: if row.encrypt { SEAL_ON } else { SEAL_OFF },
        keyed: row.key_id.is_some(),
        error: row.error,
    }
}

async fn of_the_panel(backups: &dyn Backups) -> Result<Held> {
    let mut held = Held::default();
    for archive in archives::here(backups, "").await? {
        held.add(Held {
            copies: 1,
            bytes: archive.bytes,
            last_at: Some(archive.at),
        });
    }
    Ok(held)
}

async fn on_this_server(call: &Call<ListQuery>, row: &mut Listed) -> Result<()> {
    let backups = call.require::<dyn Backups>()?;
    let mut total = Held::default();
    match of_the_panel(backups.as_ref()).await {
        Ok(held) => total.add(held),
        Err(error) => {
            tracing::warn!(error = %error, "the backups of the panel could not be counted");
        }
    }
    for shelf in copy::shelves(call)? {
        match shelf.held(call.db()).await {
            Ok(held) => total.add(held),
            Err(error) => {
                let source = shelf.name.as_str();
                tracing::warn!(source, error = %error, "copies could not be counted");
            }
        }
        row.place = format!("{} · {}", row.place, shelf.directory);
    }
    row.used = Some(i64::try_from(total.bytes).unwrap_or(i64::MAX));
    row.copies = Some(total.copies);
    row.sent_at = total.last_at;
    Ok(())
}

async fn counted(call: &Call<ListQuery>, rows: &mut [Listed]) -> Result<()> {
    if let Some(row) = rows.iter_mut().find(|row| row.kind == LOCAL) {
        on_this_server(call, row).await?;
    }
    let ids: Vec<String> = rows
        .iter()
        .filter(|row| row.kind == S3)
        .map(|row| row.id.clone())
        .collect();
    let mut usage = copy::usage(call.db(), &ids).await?;
    for row in rows.iter_mut().filter(|row| row.kind == S3) {
        let held = usage.remove(&row.id).unwrap_or_default();
        row.used = Some(held.used);
        row.copies = Some(held.copies);
        row.sent_at = held.sent_at;
    }
    Ok(())
}

fn notice(words: &Words, rows: &[Model]) -> Option<Notice> {
    if rows.is_empty() {
        return Some(
            Notice::new(words.say("backup.storage.notice.alone.title", Value::Null))
                .tone(NoticeTone::Warning)
                .text(words.say("backup.storage.notice.alone.text", Value::Null))
                .open(
                    words.say("backup.storage.notice.alone.open", Value::Null),
                    CREATE,
                    [],
                ),
        );
    }
    let down = rows.iter().find(|row| row.state == DOWN)?;
    let notice = Notice::new(words.say(
        "backup.storage.notice.down.title",
        json!({ "name": down.name }),
    ))
    .tone(NoticeTone::Danger)
    .open(
        words.say("backup.storage.notice.down.open", Value::Null),
        UPDATE,
        [("id".to_owned(), json!(down.id))],
    );
    Some(match &down.error {
        Some(error) => notice.text(retold(words, error)),
        None => notice,
    })
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Listed>> {
        let query = call.params();
        if let Some(filter) = query.filters.first() {
            return Err(KeelError::validation("keel.error.list.not_filterable")
                .field("filters[0].key")
                .param("field", filter.key.as_str()));
        }
        let words = Words::of(call)?;
        let mut rows = Entity::find()
            .order_by_asc(Expr::cust("lower(name)"))
            .all(call.db())
            .await?;
        let notice = notice(&words, &rows);
        if query
            .sort
            .as_ref()
            .is_some_and(|sort| sort.dir == SortDir::Desc)
        {
            rows.reverse();
        }
        let directory = call.require::<dyn Backups>()?.directory();
        let total = rows.len() as u64 + 1;
        let size = query.page_size as usize;
        let mut data: Vec<Listed> = std::iter::once(local(&words, directory.display().to_string()))
            .chain(rows.into_iter().map(listed))
            .skip(size.saturating_mul(query.page.saturating_sub(1) as usize))
            .take(size)
            .collect();
        counted(call, &mut data).await?;
        let page = Page::new(data, total);
        Ok(match notice {
            Some(notice) => page.notice(notice),
            None => page,
        })
    }
}

pub(super) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(List::new("backup.storage.list.title")
            .column(
                Column::new("name", ColumnType::Link)
                    .to(UPDATE, [("id", "$id")])
                    .plain_if(IS_LOCAL)
                    .sortable()
                    .primary(),
            )
            .column(Column::new("state", ColumnType::Status).beside().map([
                (WORKS, Tone::Success),
                (DOWN, Tone::Danger),
                (FULL, Tone::Warning),
            ]))
            .column(Column::new("used", ColumnType::Bytes))
            .column(Column::new("limit", ColumnType::Bytes))
            .column(Column::new("copies", ColumnType::Number))
            .column(Column::new("sentAt", ColumnType::Datetime).relative())
            .column(Column::new("seal", ColumnType::Status).map([
                (SEAL_ON, Tone::Success),
                (SEAL_OFF, Tone::Warning),
                (LOCAL, Tone::Neutral),
            ]))
            .column(Column::new("place", ColumnType::Text))
            .column(Column::new("error", ColumnType::Text).message())
            .fixed_if(IS_LOCAL)
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(UPDATE)
                    .params([("id", "$id")])
                    .default(),
            )
            .action(
                Action::new("check", ActionRole::Button)
                    .screen(CHECK)
                    .params([("storage", "$id")])
                    .icon("plug"),
            )
            .action(
                Action::new("password", ActionRole::Button)
                    .screen(PASSWORD)
                    .params([("id", "$id")])
                    .icon("key")
                    .hidden_if(HAS_NO_KEY),
            )
            .action(
                Action::new("key", ActionRole::Download)
                    .function(KEY)
                    .params([("id", "$id")])
                    .icon("download")
                    .hidden_if(HAS_NO_KEY),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        from: Some(PREVIEW.to_owned()),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "check", "password", "key", "delete"])
            .empty("backup.storage.empty", Some("create"))
            .invalidate_on([EVENTS]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(super) fn get() -> FunctionDef {
    function::<Pick, Opened>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = found(call.db(), &call.params().id).await?;
            Ok(Opened {
                addressing: Addressing::of(row.style.as_deref()),
                limit_gib: row.limit_bytes.map(gib_of),
                id: row.id,
                name: row.name,
                endpoint: row.endpoint,
                bucket: row.bucket,
                folder: row.prefix,
                access_key: row.access_key,
                region: row.region,
                storage_class: row.storage_class,
                encrypt: row.encrypt,
                keyed: row.key_id.is_some(),
            })
        })
}

pub(super) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let words = Words::of(&call)?;
            let mut select = Entity::find();
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select.filter(Expr::col(Stored::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(Stored::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(Stored::Id.is_in(query.values.iter().map(String::as_str)));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(Stored::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            Ok(Choices {
                data: rows.into_iter().map(|row| choice(&words, row)).collect(),
                more,
                total: None,
            })
        })
}

fn choice(words: &Words, row: Model) -> Choice {
    let choice = Choice::new(row.id, row.name);
    if row.encrypt {
        choice
    } else {
        choice.hint(words.say("backup.storage.hint.unsealed", Value::Null))
    }
}
