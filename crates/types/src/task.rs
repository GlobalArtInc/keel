use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::id::Id;
use crate::texts::{is_key, is_placeholder};

pub const DOWNLOAD_FUNCTION: &str = "task.download";

const TITLE_PARAMS: usize = 8;
const TITLE_CHARS: usize = 200;
const ELLIPSIS: char = '\u{2026}';

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, thiserror::Error)]
#[error("unknown task state: {0}")]
pub struct UnknownTaskState(String);

impl TaskState {
    pub const ALL: [TaskState; 6] = [
        TaskState::Queued,
        TaskState::Running,
        TaskState::Done,
        TaskState::Failed,
        TaskState::Cancelled,
        TaskState::Interrupted,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            TaskState::Queued => "queued",
            TaskState::Running => "running",
            TaskState::Done => "done",
            TaskState::Failed => "failed",
            TaskState::Cancelled => "cancelled",
            TaskState::Interrupted => "interrupted",
        }
    }

    pub const fn is_final(self) -> bool {
        matches!(
            self,
            TaskState::Done | TaskState::Failed | TaskState::Cancelled | TaskState::Interrupted
        )
    }
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskState {
    type Err = UnknownTaskState;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        TaskState::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
            .ok_or_else(|| UnknownTaskState(text.to_owned()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct TaskTitle {
    key: String,
    params: BTreeMap<String, TitleValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TitleValue {
    Text(String),
    Number(i64),
}

#[derive(Debug, thiserror::Error)]
pub enum InvalidTitle {
    #[error("the title of a task is not named by a key of the dictionary: {0:?}")]
    Key(String),
    #[error("the title of a task has a parameter no placeholder can name: {0:?}")]
    Param(String),
    #[error("the title of a task has more than {TITLE_PARAMS} parameters")]
    TooMany,
}

impl TaskTitle {
    pub fn new(key: impl Into<String>) -> Result<Self, InvalidTitle> {
        let key = key.into();
        if !is_key(&key) {
            return Err(InvalidTitle::Key(key));
        }
        Ok(Self {
            key,
            params: BTreeMap::new(),
        })
    }

    pub fn with(
        mut self,
        name: impl Into<String>,
        value: impl Into<TitleValue>,
    ) -> Result<Self, InvalidTitle> {
        let name = name.into();
        if !is_placeholder(&name) {
            return Err(InvalidTitle::Param(name));
        }
        if self.params.len() >= TITLE_PARAMS && !self.params.contains_key(&name) {
            return Err(InvalidTitle::TooMany);
        }
        self.params.insert(name, value.into().shortened());
        Ok(self)
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn params(&self) -> &BTreeMap<String, TitleValue> {
        &self.params
    }
}

impl<'de> Deserialize<'de> for TaskTitle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            key: String,
            params: BTreeMap<String, TitleValue>,
        }

        let Wire { key, params } = Wire::deserialize(deserializer)?;
        let mut title = Self::new(key).map_err(de::Error::custom)?;
        for (name, value) in params {
            title = title.with(name, value).map_err(de::Error::custom)?;
        }
        Ok(title)
    }
}

impl TitleValue {
    fn shortened(self) -> Self {
        match self {
            Self::Text(text) if text.chars().count() > TITLE_CHARS => Self::Text(
                text.chars()
                    .take(TITLE_CHARS - 1)
                    .chain([ELLIPSIS])
                    .collect(),
            ),
            other => other,
        }
    }
}

impl From<String> for TitleValue {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for TitleValue {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<i64> for TitleValue {
    fn from(number: i64) -> Self {
        Self::Number(number)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskRef {
    pub task: TaskLink,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskLink {
    pub id: Id,
}

impl TaskRef {
    pub fn new(id: Id) -> Self {
        Self {
            task: TaskLink { id },
        }
    }

    pub fn id(&self) -> Id {
        self.task.id
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFile {
    pub filename: String,
    pub content_type: String,
}

impl DownloadFile {
    pub fn new(filename: impl Into<String>, content_type: impl Into<String>) -> Self {
        Self {
            filename: filename.into(),
            content_type: content_type.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadRef {
    pub download: DownloadLink,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadLink {
    pub function: String,
    pub params: Map<String, Value>,
}

impl DownloadRef {
    pub fn new(function: impl Into<String>, params: Map<String, Value>) -> Self {
        Self {
            download: DownloadLink {
                function: function.into(),
                params,
            },
        }
    }

    pub fn of_task(id: Id) -> Self {
        let mut params = Map::new();
        params.insert("id".to_owned(), Value::String(id.to_string()));
        Self::new(DOWNLOAD_FUNCTION, params)
    }

    pub fn function(&self) -> &str {
        &self.download.function
    }

    pub fn params(&self) -> &Map<String, Value> {
        &self.download.params
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupResult {
    pub updated: u64,
}

impl GroupResult {
    pub fn new(updated: u64) -> Self {
        Self { updated }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskProgress {
    pub id: Id,
    pub function: String,
    pub state: TaskState,
    pub done: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_state_names_itself_and_parses_back() {
        for state in TaskState::ALL {
            assert_eq!(state.as_str().parse::<TaskState>().unwrap(), state);
            assert_eq!(state.to_string(), state.as_str());
            assert_eq!(serde_json::to_value(state).unwrap(), json!(state.as_str()));
        }
        assert_eq!(
            "paused".parse::<TaskState>().unwrap_err().to_string(),
            "unknown task state: paused"
        );
    }

    #[test]
    fn queued_and_running_are_the_only_open_states() {
        let open: Vec<TaskState> = TaskState::ALL
            .into_iter()
            .filter(|state| !state.is_final())
            .collect();
        assert_eq!(open, [TaskState::Queued, TaskState::Running]);
    }

    #[test]
    fn a_task_ref_answers_the_job_under_task() {
        let id: Id = "01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse().unwrap();
        let reference = TaskRef::new(id);
        assert_eq!(reference.id(), id);
        assert_eq!(
            serde_json::to_value(reference).unwrap(),
            json!({ "task": { "id": "01J9Q3W6B1R8N5X2K4T7M0V9Z3" } })
        );
        let parsed: TaskRef =
            serde_json::from_value(json!({ "task": { "id": "01J9Q3W6B1R8N5X2K4T7M0V9Z3" } }))
                .unwrap();
        assert_eq!(parsed, reference);
    }

    #[test]
    fn a_title_keeps_its_key_and_its_parameters_and_always_writes_both() {
        let title = TaskTitle::new("shop.order.restart").unwrap();
        assert_eq!(
            serde_json::to_value(&title).unwrap(),
            json!({ "key": "shop.order.restart", "params": {} })
        );
        let title = title
            .with("name", "web")
            .and_then(|title| title.with("count", 3_i64))
            .unwrap();
        let wire = json!({ "key": "shop.order.restart", "params": { "count": 3, "name": "web" } });
        assert_eq!(serde_json::to_value(&title).unwrap(), wire);
        assert_eq!(serde_json::from_value::<TaskTitle>(wire).unwrap(), title);
        assert_eq!(title.params()["name"], TitleValue::Text("web".to_owned()));
    }

    #[test]
    fn a_long_text_of_a_title_is_cut_between_two_characters() {
        let named = |name: String| {
            let title = TaskTitle::new("shop.order.pull").unwrap();
            match &title.with("name", name).unwrap().params()["name"] {
                TitleValue::Text(text) => text.clone(),
                other => panic!("{other:?}"),
            }
        };
        let whole = "я".repeat(TITLE_CHARS);
        assert_eq!(named(whole.clone()), whole);
        let cut = named(format!("{whole}я"));
        assert_eq!(cut.chars().count(), TITLE_CHARS);
        assert_eq!(cut, format!("{}…", "я".repeat(TITLE_CHARS - 1)));
    }

    #[test]
    fn a_title_refuses_a_key_or_a_name_of_a_wrong_form_and_a_ninth_parameter() {
        for key in [
            "",
            "restart",
            "shop..restart",
            ".restart",
            "shop.order restart",
        ] {
            assert!(
                matches!(TaskTitle::new(key), Err(InvalidTitle::Key(_))),
                "{key}"
            );
        }
        let title = TaskTitle::new("shop.order.restart").unwrap();
        for name in ["", "first name", "the.name", "1st"] {
            let refused = title.clone().with(name, "web");
            assert!(matches!(refused, Err(InvalidTitle::Param(_))), "{name}");
        }
        let full = (0..TITLE_PARAMS).try_fold(title, |title, n| title.with(format!("p{n}"), 1_i64));
        let full = full.unwrap();
        assert!(full.clone().with("p0", 2_i64).is_ok());
        assert!(matches!(
            full.with("more", 1_i64),
            Err(InvalidTitle::TooMany)
        ));
        for wire in [
            json!({ "key": "restart", "params": {} }),
            json!({ "key": "shop.order.restart", "params": { "the.name": "web" } }),
            json!({ "key": "shop.order.restart", "params": { "name": 1.5 } }),
            json!({ "key": "shop.order.restart", "params": { "name": null } }),
        ] {
            assert!(
                serde_json::from_value::<TaskTitle>(wire.clone()).is_err(),
                "{wire}"
            );
        }
    }

    #[test]
    fn a_download_ref_points_at_task_download_with_the_job_id_and_a_file_names_its_type() {
        let id: Id = "01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse().unwrap();
        let reference = DownloadRef::of_task(id);
        assert_eq!(reference.function(), DOWNLOAD_FUNCTION);
        assert_eq!(
            serde_json::to_value(&reference).unwrap(),
            json!({ "download": { "function": "task.download", "params": { "id": "01J9Q3W6B1R8N5X2K4T7M0V9Z3" } } })
        );
        let parsed: DownloadRef = serde_json::from_value(json!({
            "download": { "function": "dns.zone.export", "params": { "zone": "example.org" } }
        }))
        .unwrap();
        assert_eq!(parsed.function(), "dns.zone.export");
        assert_eq!(parsed.params()["zone"], json!("example.org"));
        let file = DownloadFile::new("notes.csv", "text/csv; charset=utf-8");
        assert_eq!(
            serde_json::to_value(&file).unwrap(),
            json!({ "filename": "notes.csv", "contentType": "text/csv; charset=utf-8" })
        );
    }

    #[test]
    fn a_group_result_counts_the_updated_rows() {
        let result = GroupResult::new(3);
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({ "updated": 3 })
        );
        let parsed: GroupResult = serde_json::from_value(json!({ "updated": 3 })).unwrap();
        assert_eq!(parsed, result);
        assert!(serde_json::from_value::<GroupResult>(json!({})).is_err());
    }

    #[test]
    fn a_progress_frame_omits_what_it_does_not_know() {
        let frame = TaskProgress {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse().unwrap(),
            function: "note.export".into(),
            state: TaskState::Running,
            done: 2,
            total: None,
            message: None,
        };
        assert_eq!(
            serde_json::to_value(&frame).unwrap(),
            json!({ "id": "01J9Q3W6B1R8N5X2K4T7M0V9Z3", "function": "note.export", "state": "running", "done": 2 })
        );
        let full: TaskProgress = serde_json::from_value(json!({
            "id": "01J9Q3W6B1R8N5X2K4T7M0V9Z3", "function": "note.export", "state": "done",
            "done": 3, "total": 3, "message": "exported"
        }))
        .unwrap();
        assert_eq!(full.state, TaskState::Done);
        assert_eq!(full.total, Some(3));
        assert_eq!(full.message.as_deref(), Some("exported"));
    }
}
