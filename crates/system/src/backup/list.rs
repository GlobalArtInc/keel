use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::chrono_tz::Tz;
use keel_sdk::prelude::*;
use keel_sdk::serde_json;
use keel_sdk::system::{BackupManifest, Backups};
use keel_sdk::types::{Filter, FilterOp, FilterValue};

use super::keep::Away;
use super::schedule::archive::{self, Details, ids_of};
use super::schedule::{EDIT as SCHEDULE_EDIT, SOURCE, Working, notice};
use super::storage::copy::{CopyState, CopyView, copies_of};
use super::storage::uses::choices;
use super::storage::{Words, parted};
use super::{CREATE, DELETE, DOWNLOAD, LIST, MENU_ICON, PREVIEW, RESTORE};

pub const ARCHIVE_SUFFIX: &str = ".tar.zst";
pub const ERROR_DIRECTORY: &str = "backup.error.directory";
const SORT_AT: &str = "at";
const SORT_FILE: &str = "file";
const SORT_BYTES: &str = "bytes";
pub(super) const HERE: &str = "backup.place.here";
const UNREACHED: &str = "!here && state != 'ready'";
const TAKEN: &str = "taken";
const LEFT_OUT: &str = "backup.left_out";
const MOMENT: &str = "%Y-%m-%d %H:%M";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "lowercase")]
pub enum Delivery {
    Waiting,
    Sending,
    Failed,
}

impl Delivery {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Sending => "sending",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "lowercase")]
pub enum ArchiveState {
    Ready,
    Sending,
    Unsent,
}

impl ArchiveState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Sending => "sending",
            Self::Unsent => "unsent",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct ArchiveRow {
    pub file: String,
    pub bytes: u64,
    pub at: DateTime<Utc>,
    pub keel: String,
    pub products: String,
    pub tables: u32,
    pub sources: u32,
    pub secret_key: bool,
    pub here: bool,
    pub places: Vec<String>,
    pub sending: Option<Delivery>,
    pub scheduled: bool,
    pub customer_data: bool,
    pub state: ArchiveState,
    pub reason: Option<String>,
    pub taken: String,
    #[serde(skip)]
    pub(super) is_whole: bool,
    #[serde(skip)]
    left_out: Vec<String>,
}

impl ArchiveRow {
    fn of(file: String, bytes: u64, manifest: &BackupManifest, server: &str) -> Self {
        Self {
            file,
            bytes,
            at: manifest.at,
            keel: manifest.keel.clone(),
            products: manifest
                .products
                .iter()
                .map(|product| product.id.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            tables: u32::try_from(manifest.tables.len()).unwrap_or(u32::MAX),
            sources: u32::try_from(manifest.sources.len()).unwrap_or(u32::MAX),
            secret_key: manifest.secret_key,
            here: true,
            places: vec![server.to_owned()],
            sending: None,
            scheduled: false,
            customer_data: manifest.omitted.is_empty(),
            state: ArchiveState::Ready,
            reason: None,
            taken: String::new(),
            is_whole: true,
            left_out: manifest
                .left_out
                .iter()
                .map(|left| left.file.clone())
                .collect(),
        }
    }

    fn away(row: &archive::Model, details: Details) -> Self {
        Self {
            file: row.file.clone(),
            bytes: u64::try_from(row.bytes).unwrap_or_default(),
            at: details.taken_at,
            keel: details.keel,
            products: details
                .products
                .iter()
                .map(|product| product.id.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            tables: details.tables,
            sources: details.sources,
            secret_key: details.secret_key,
            here: false,
            places: Vec::new(),
            sending: None,
            scheduled: true,
            customer_data: details.customer_data,
            state: ArchiveState::Ready,
            reason: None,
            taken: String::new(),
            is_whole: true,
            left_out: Vec::new(),
        }
    }

    fn on_schedule(
        mut self,
        row: &archive::Model,
        copies: &[CopyView],
        names: &BTreeMap<String, String>,
        words: &Words,
    ) -> Self {
        let stored = row
            .own(copies)
            .filter(|copy| copy.state == CopyState::Stored)
            .filter_map(|copy| names.get(&copy.storage_id).cloned());
        self.places.extend(stored);
        let away = row.away(copies);
        self.is_whole = !self.here || away != Away::Failed;
        self.sending = match away {
            Away::Nowhere | Away::Stored => None,
            Away::Sending => Some(Delivery::Sending),
            Away::Queued if row.unsent.is_none() => Some(Delivery::Waiting),
            Away::Queued | Away::Failed => Some(Delivery::Failed),
        };
        self.state = match self.sending {
            None => ArchiveState::Ready,
            Some(Delivery::Failed) => ArchiveState::Unsent,
            Some(Delivery::Waiting | Delivery::Sending) => ArchiveState::Sending,
        };
        self.scheduled = true;
        self.customer_data = row.customer_data;
        self.reason = match away {
            Away::Queued | Away::Failed => why(row, copies, words),
            Away::Nowhere | Away::Sending | Away::Stored => None,
        };
        self
    }

    fn noted(mut self, say: impl FnOnce(&str) -> String) -> Self {
        if self.left_out.is_empty() {
            return self;
        }
        let note = say(&self.left_out.join(", "));
        self.reason = Some(match self.reason.take() {
            Some(why) => format!("{}. {note}", why.trim_end_matches('.')),
            None => note,
        });
        self
    }

    fn value(&self, key: &str) -> String {
        match key {
            "file" => self.file.clone(),
            "bytes" => self.bytes.to_string(),
            "at" => self.at.to_rfc3339(),
            "keel" => self.keel.clone(),
            "products" => self.products.clone(),
            "tables" => self.tables.to_string(),
            "sources" => self.sources.to_string(),
            "secretKey" => self.secret_key.to_string(),
            "here" => self.here.to_string(),
            "places" => self.places.join(", "),
            "sending" => self.sending.map_or("", Delivery::as_str).to_owned(),
            "scheduled" => self.scheduled.to_string(),
            "customerData" => self.customer_data.to_string(),
            "state" => self.state.as_str().to_owned(),
            "reason" => self.reason.clone().unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn matches(&self, filter: &Filter) -> bool {
        let actual = self.value(&filter.key);
        let compare = |expected: &str| match filter.key.as_str() {
            "bytes" | "tables" | "sources" => {
                let left = actual.parse::<u64>().unwrap_or_default();
                let right = expected.parse::<u64>().unwrap_or_default();
                left.cmp(&right)
            }
            _ => actual.as_str().cmp(expected),
        };
        match &filter.value {
            FilterValue::Many(expected) => match filter.op {
                FilterOp::Ne => !expected
                    .iter()
                    .any(|value| compare(value) == Ordering::Equal),
                _ => expected
                    .iter()
                    .any(|value| compare(value) == Ordering::Equal),
            },
            FilterValue::One(expected) => {
                let ordering = compare(expected);
                match filter.op {
                    FilterOp::Eq => ordering == Ordering::Equal,
                    FilterOp::Ne => ordering != Ordering::Equal,
                    FilterOp::Gt => ordering == Ordering::Greater,
                    FilterOp::Gte => ordering != Ordering::Less,
                    FilterOp::Lt => ordering == Ordering::Less,
                    FilterOp::Lte => ordering != Ordering::Greater,
                }
            }
        }
    }
}

fn why(row: &archive::Model, copies: &[CopyView], words: &Words) -> Option<String> {
    let of_copy = row
        .own(copies)
        .filter(|copy| copy.state != CopyState::Deleting)
        .find_map(|copy| copy.error.as_ref());
    match of_copy {
        Some(fault) => Some(words.say(&fault.key, fault.params.clone())),
        None => row.unsent.as_deref().map(|unsent| {
            let (key, params) = parted(unsent);
            words.say(key, params)
        }),
    }
}

pub(super) fn dated(at: DateTime<Utc>, tz: Tz) -> String {
    at.with_timezone(&tz).format(MOMENT).to_string()
}

pub fn is_archive_name(name: &str) -> bool {
    name.ends_with(ARCHIVE_SUFFIX)
        && name.len() > ARCHIVE_SUFFIX.len()
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
}

pub fn archive_path(directory: &Path, name: &str) -> Option<PathBuf> {
    is_archive_name(name).then(|| directory.join(name))
}

pub(super) fn length_of(directory: &Path, name: &str) -> Result<Option<u64>> {
    let Some(path) = archive_path(directory, name) else {
        return Ok(None);
    };
    match std::fs::symlink_metadata(&path) {
        Ok(found) => Ok(found.is_file().then_some(found.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(KeelError::internal(ERROR_DIRECTORY)
            .param("path", directory.display().to_string())
            .source(error)),
    }
}

pub(super) async fn here(backups: &dyn Backups, server: &str) -> Result<Vec<ArchiveRow>> {
    let directory = backups.directory();
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(KeelError::internal(ERROR_DIRECTORY)
                .param("path", directory.display().to_string())
                .source(error));
        }
    };
    let mut rows = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            KeelError::internal(ERROR_DIRECTORY)
                .param("path", directory.display().to_string())
                .source(error)
        })?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_archive_name(&name) || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let bytes = entry.metadata().map(|meta| meta.len()).unwrap_or_default();
        match backups.inspect(&entry.path()).await {
            Ok(manifest) => rows.push(ArchiveRow::of(name, bytes, &manifest, server)),
            Err(error) => {
                tracing::warn!(file = %name, error = %error, "an archive under backups/ is not readable and is not listed");
            }
        }
    }
    Ok(rows)
}

pub(super) async fn rows(backups: &dyn Backups, db: &Db, words: &Words) -> Result<Vec<ArchiveRow>> {
    let server = words.say(HERE, json!({}));
    let scheduled = archive::all(db).await?;
    let copies = copies_of(db, SOURCE, &ids_of(&scheduled)).await?;
    let names: BTreeMap<String, String> = choices(db)
        .await?
        .into_iter()
        .map(|storage| (storage.id, storage.name))
        .collect();
    let mut found = BTreeSet::new();
    let mut rows = Vec::new();
    for row in here(backups, &server).await? {
        let own = scheduled
            .iter()
            .find(|own| own.file == row.file && own.is_of(row.bytes));
        let row = match own {
            Some(own) => {
                found.insert(own.id.as_str());
                row.on_schedule(own, &copies, &names, words)
            }
            None => row,
        };
        rows.push(row.noted(|files| words.say(LEFT_OUT, json!({ "files": files }))));
    }
    let elsewhere = scheduled
        .iter()
        .filter(|own| !found.contains(own.id.as_str()) && own.away(&copies) == Away::Stored);
    for own in elsewhere {
        match serde_json::from_value(own.details.clone()) {
            Ok(details) => {
                rows.push(ArchiveRow::away(own, details).on_schedule(own, &copies, &names, words));
            }
            Err(error) => {
                tracing::warn!(file = %own.file, error = %error, "what is kept about a copy of the panel is not readable, so it is not listed");
            }
        }
    }
    Ok(rows)
}

struct ArchiveSource;

#[async_trait]
impl ListSource for ArchiveSource {
    type Row = ArchiveRow;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<ArchiveRow>> {
        let backups = call.require::<dyn Backups>()?;
        let query = call.params();
        let search = query.search.trim().to_lowercase();
        let words = Words::of(call)?;
        let tz = call.tz();
        drop(call.require::<Working>()?.files().await);
        let mut rows: Vec<ArchiveRow> = rows(backups.as_ref(), call.db(), &words)
            .await?
            .into_iter()
            .filter(|row| search.is_empty() || row.file.to_lowercase().contains(&search))
            .filter(|row| query.filters.iter().all(|filter| row.matches(filter)))
            .collect();
        let (key, dir) = query
            .sort
            .as_ref()
            .map_or((SORT_AT, SortDir::Desc), |sort| {
                (sort.key.as_str(), sort.dir)
            });
        rows.sort_by(|left, right| {
            let ordering = match key {
                SORT_BYTES => left.bytes.cmp(&right.bytes),
                SORT_FILE => left.file.cmp(&right.file),
                _ => left.at.cmp(&right.at),
            }
            .then_with(|| left.file.cmp(&right.file));
            match dir {
                SortDir::Asc => ordering,
                SortDir::Desc => ordering.reverse(),
            }
        });
        let total = rows.len() as u64;
        let size = query.page_size as usize;
        let start = (query.page as usize - 1).saturating_mul(size);
        let data = rows
            .into_iter()
            .skip(start)
            .take(size)
            .map(|mut row| {
                row.taken = dated(row.at, tz);
                row
            })
            .collect();
        Ok(Page::new(data, total).notice(notice(call).await?))
    }
}

pub(super) fn list() -> FunctionDef {
    function::<ListQuery, Page<ArchiveRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .key(SORT_FILE)
        .ui(List::new("backup.list.title")
            .search([SORT_FILE])
            .column(
                Column::new(SORT_AT, ColumnType::Datetime)
                    .sortable()
                    .primary(),
            )
            .column(Column::new("state", ColumnType::Status).map([
                (ArchiveState::Ready.as_str(), Tone::Success),
                (ArchiveState::Sending.as_str(), Tone::Info),
                (ArchiveState::Unsent.as_str(), Tone::Warning),
            ]))
            .column(Column::new("customerData", ColumnType::Boolean))
            .column(Column::new("secretKey", ColumnType::Boolean))
            .column(Column::new(SORT_BYTES, ColumnType::Bytes).sortable())
            .column(Column::new("places", ColumnType::Tags))
            .column(Column::new("reason", ColumnType::Text).message())
            .column(Column::new(SORT_FILE, ColumnType::Text).sortable())
            .column(Column::new("keel", ColumnType::Text))
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon(MENU_ICON),
            )
            .action(
                Action::new("download", ActionRole::Download)
                    .function(DOWNLOAD)
                    .params([("archive", "$id")])
                    .hidden_if(UNREACHED),
            )
            .action(
                Action::new("restore", ActionRole::Button)
                    .function(RESTORE)
                    .params([("archive", "$id")])
                    .hidden_if(UNREACHED)
                    .icon("history")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some(TAKEN.to_owned()),
                        input: None,
                        from: None,
                    }),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some(TAKEN.to_owned()),
                        input: Some(ConfirmInput::Count),
                        from: Some(PREVIEW.to_owned()),
                    }),
            )
            .action(
                Action::new("schedule", ActionRole::Button)
                    .screen(SCHEDULE_EDIT)
                    .icon("calendar"),
            )
            .action(Action::new("refresh", ActionRole::Refresh))
            .row_actions(["download", "restore", "delete"])
            .empty("backup.empty", Some("create"))
            .invalidate_on(["backup.*"]))
        .default_sort(SORT_AT, SortDir::Desc)
        .source(ArchiveSource)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(at: &str, products: &[&str]) -> BackupManifest {
        BackupManifest {
            keel: "0.1.0".into(),
            at: at.parse().unwrap(),
            instance: None,
            schema: "keel".into(),
            products: products
                .iter()
                .map(|id| keel_sdk::system::BackupProduct {
                    id: (*id).to_owned(),
                    version: "0.1.0".into(),
                })
                .collect(),
            modules: Vec::new(),
            tables: Vec::new(),
            sources: vec!["dns.zonefiles".into()],
            omitted: Vec::new(),
            config: Vec::new(),
            left_out: Vec::new(),
            data: Vec::new(),
            secret_key: true,
        }
    }

    #[test]
    fn archive_names_end_with_the_suffix_and_stay_inside_the_directory() {
        assert!(is_archive_name("keel-0.1.0-20260921T101530Z.tar.zst"));
        assert!(!is_archive_name(".tar.zst"));
        assert!(!is_archive_name(".hidden.tar.zst"));
        assert!(!is_archive_name("../other.tar.zst"));
        assert!(!is_archive_name("notes.txt"));
        assert_eq!(
            archive_path(Path::new("/var/lib/keel/backups"), "a.tar.zst"),
            Some(PathBuf::from("/var/lib/keel/backups/a.tar.zst"))
        );
        assert_eq!(
            archive_path(Path::new("/var/lib/keel/backups"), "a/b.tar.zst"),
            None
        );
    }

    #[test]
    fn a_row_is_built_from_the_manifest_and_answers_filters_by_column() {
        let row = ArchiveRow::of(
            "keel-0.1.0-a.tar.zst".into(),
            2048,
            &manifest("2026-09-21T10:15:30Z", &["demo", "dns"]),
            "Server",
        );
        assert_eq!(row.products, "demo, dns");
        assert_eq!(row.sources, 1);
        assert!(row.secret_key);
        let mut left = manifest("2026-09-21T10:15:30Z", &["demo"]);
        left.left_out = ["a.key", "b.yaml"]
            .map(|file| keel_sdk::system::BackupLeftOut {
                file: file.into(),
                without: None,
            })
            .into();
        let mut left = ArchiveRow::of("keel-0.1.0-b.tar.zst".into(), 1, &left, "Server");
        let say = |files: &str| format!("Without {files}");
        assert_eq!(
            left.clone().noted(say).reason.as_deref(),
            Some("Without a.key, b.yaml")
        );
        left.reason = Some("The storage does not answer.".to_owned());
        assert_eq!(
            left.noted(say).reason.as_deref(),
            Some("The storage does not answer. Without a.key, b.yaml")
        );
        assert_eq!(row.clone().noted(say).reason, None);
        let json = serde_json::to_value(&row).unwrap();
        assert_eq!(json["secretKey"], json!(true));
        assert_eq!(json["bytes"], json!(2048));
        assert_eq!(json["here"], json!(true));
        assert_eq!(json["places"], json!(["Server"]));
        assert_eq!(json["sending"], json!(null));
        assert_eq!(json["scheduled"], json!(false));
        assert_eq!(json["customerData"], json!(true));
        assert_eq!(json["state"], json!("ready"));
        let filter = |key: &str, op: FilterOp, value: FilterValue| Filter {
            key: key.to_owned(),
            op,
            value,
        };
        assert!(row.matches(&filter(
            "keel",
            FilterOp::Eq,
            FilterValue::One("0.1.0".into())
        )));
        assert!(!row.matches(&filter(
            "keel",
            FilterOp::Ne,
            FilterValue::One("0.1.0".into())
        )));
        assert!(row.matches(&filter(
            "bytes",
            FilterOp::Gt,
            FilterValue::One("1000".into())
        )));
        assert!(row.matches(&filter(
            "bytes",
            FilterOp::Lte,
            FilterValue::One("2048".into())
        )));
        assert!(!row.matches(&filter(
            "bytes",
            FilterOp::Lt,
            FilterValue::One("999".into())
        )));
        assert!(row.matches(&filter(
            "tables",
            FilterOp::Gte,
            FilterValue::One("0".into())
        )));
        assert!(row.matches(&filter(
            "secretKey",
            FilterOp::Eq,
            FilterValue::Many(vec!["true".into(), "maybe".into()])
        )));
        assert!(row.matches(&filter(
            "products",
            FilterOp::Ne,
            FilterValue::Many(vec!["demo".into()])
        )));
        assert_eq!(row.value("unknown"), "");
        assert_eq!(row.value("at"), "2026-09-21T10:15:30+00:00");
    }

    #[test]
    fn the_list_is_an_admin_screen_with_the_actions_of_an_archive() {
        let def = list();
        assert_eq!(def.name(), LIST);
        assert_eq!(def.kind(), Kind::List);
        assert_eq!(def.access().level, Level::Admin);
        assert_eq!(def.key(), Some("file"));
        let descriptor = serde_json::to_value(def.descriptor().expect("compiles")).unwrap();
        let actions: Vec<&str> = descriptor["ui"]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|action| action["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            actions,
            [
                "create", "download", "restore", "delete", "schedule", "refresh"
            ]
        );
        assert_eq!(
            descriptor["ui"]["actions"][4]["screen"],
            json!(SCHEDULE_EDIT)
        );
        let columns: Vec<&str> = descriptor["ui"]["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|column| column["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            columns,
            [
                "at",
                "state",
                "customerData",
                "secretKey",
                "bytes",
                "places",
                "reason",
                "file",
                "keel"
            ]
        );
        assert_eq!(
            descriptor["ui"]["row_actions"],
            json!(["download", "restore", "delete"])
        );
        for action in [1, 2] {
            let action = &descriptor["ui"]["actions"][action];
            assert_eq!(action["params"]["archive"], json!("$id"));
            assert_eq!(
                action["hidden_if"],
                json!({ "and": [{ "not": { "truthy": "here" } }, { "ne": ["state", "ready"] }] })
            );
        }
        assert_eq!(
            descriptor["ui"]["actions"][3]["confirm"]["from"],
            json!(PREVIEW)
        );
        assert_eq!(descriptor["ui"]["empty"]["title"], json!("backup.empty"));
        let spec = def.list_spec().expect("a list spec");
        assert_eq!(spec.sortable, ["at", "bytes", "file"]);
        assert_eq!(
            spec.default_sort.as_ref().map(|sort| sort.key.as_str()),
            Some("at")
        );
    }
}
