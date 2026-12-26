use std::collections::HashSet;

use keel::prelude::*;
use keel_containers_compose::{FILE_LIMIT, VALUE_LIMIT, Variable, is_file_name};
use keel_containers_rules::names::{Name, VariableName};

use crate::stored::{HeldFile, Stored};

pub(crate) const SET_LIMIT: usize = 4 * 1024 * 1024;
const FILES_MAX: usize = 64;
const VARIABLES_MAX: usize = 512;
const NAME_MAX: usize = 63;
const VARIABLE_NAME_MAX: usize = 128;
const ID_MAX: usize = 64;
const ERROR_NAME: &str = "containers.stack.error.name";
const ERROR_VARIABLE: &str = "containers.stack.error.variable";
const ERROR_FILE: &str = "containers.stack.error.file";
const ERROR_TWICE: &str = "containers.stack.error.twice";
const ERROR_LARGE: &str = "containers.stack.error.large";
const ERROR_TOTAL: &str = "containers.stack.error.total";
const ERROR_MISSING: &str = "containers.stack.error.missing";
const ERROR_REVEAL: &str = "containers.stack.error.reveal";

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackVariableGiven",
    rename_all = "camelCase"
)]
pub(crate) struct VariableGiven {
    #[schemars(length(min = 1, max = VARIABLE_NAME_MAX))]
    name: String,
    value: Option<Secret>,
    secret: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackFileGiven",
    rename_all = "camelCase"
)]
pub(crate) struct FileGiven {
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    content: Option<Secret>,
    secret: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackDraft",
    rename_all = "camelCase"
)]
pub(crate) struct Draft {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) server: String,
    #[schemars(length(min = 1, max = NAME_MAX))]
    pub(crate) name: String,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub(crate) file: String,
    #[schemars(length(max = VARIABLES_MAX), extend("x-keel" = json!({ "secret": true })))]
    variables: Vec<VariableGiven>,
    #[schemars(length(max = FILES_MAX), extend("x-keel" = json!({ "secret": true })))]
    files: Vec<FileGiven>,
    #[schemars(length(max = ID_MAX))]
    pub(crate) stack: Option<String>,
}

pub(crate) struct Taken<T> {
    pub(crate) item: T,
    pub(crate) fate: Fate,
}

pub(crate) struct Given {
    pub(crate) variables: Vec<Taken<Variable>>,
    pub(crate) files: Vec<Taken<HeldFile>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    Added,
    Changed,
    Kept,
}

impl Fate {
    fn of(known: bool, same: bool) -> Self {
        match (known, same) {
            (false, _) => Self::Added,
            (true, false) => Self::Changed,
            (true, true) => Self::Kept,
        }
    }
}

impl Draft {
    pub(crate) fn admit(&self) -> Result<()> {
        if Name::new(self.name.as_str()).is_err() {
            return Err(KeelError::validation(ERROR_NAME).field("name"));
        }
        within(self.file.len(), FILE_LIMIT, "file")?;
        let mut seen = HashSet::new();
        for (index, given) in self.variables.iter().enumerate() {
            let at = |member: &str| format!("variables[{index}].{member}");
            if VariableName::new(given.name.as_str()).is_err() {
                return Err(KeelError::validation(ERROR_VARIABLE).field(at("name")));
            }
            if !seen.insert(given.name.as_str()) {
                return Err(KeelError::validation(ERROR_TWICE).field(at("name")));
            }
            within(length(given.value.as_ref()), VALUE_LIMIT, &at("value"))?;
        }
        let mut seen = HashSet::new();
        for (index, given) in self.files.iter().enumerate() {
            let at = |member: &str| format!("files[{index}].{member}");
            if !is_file_name(&given.name) {
                return Err(KeelError::validation(ERROR_FILE).field(at("name")));
            }
            if !seen.insert(given.name.as_str()) {
                return Err(KeelError::validation(ERROR_TWICE).field(at("name")));
            }
            within(length(given.content.as_ref()), FILE_LIMIT, &at("content"))?;
        }
        Ok(())
    }

    pub(crate) fn given(&self, stored: &Stored) -> Result<Given> {
        let given = Given {
            variables: self.variables(stored)?,
            files: self.files(stored)?,
        };
        self.fits(&given)?;
        Ok(given)
    }

    pub(crate) fn secrets_given(&self, stored: &Stored) -> (Vec<&str>, Vec<&str>) {
        let variables = self.variables.iter().filter(|given| {
            let was_secret = || {
                stored
                    .variable(&given.name)
                    .is_some_and(|row| row.sealed.is_some())
            };
            given.value.is_some() && (given.secret || was_secret())
        });
        let files = self.files.iter().filter(|given| {
            let was_secret = || stored.file(&given.name).is_some_and(|row| row.secret);
            given.content.is_some() && (given.secret || was_secret())
        });
        (
            variables.map(|given| given.name.as_str()).collect(),
            files.map(|given| given.name.as_str()).collect(),
        )
    }

    pub(crate) fn secret_files_kept(&self, stored: &Stored) -> Vec<&str> {
        let kept = self.files.iter().filter(|given| {
            let row = stored.file(&given.name);
            given.content.is_none() && row.is_some_and(|row| row.secret)
        });
        kept.map(|given| given.name.as_str()).collect()
    }

    fn fits(&self, given: &Given) -> Result<()> {
        let values = self.variables.iter().zip(&given.variables).enumerate();
        let values = values.map(|(index, (asked, taken))| {
            let size = taken.item.value.len();
            (
                asked.value.is_none(),
                size,
                format!("variables[{index}].value"),
            )
        });
        let contents = self.files.iter().zip(&given.files).enumerate();
        let contents = contents.map(|(index, (asked, taken))| {
            let size = taken.item.content.len();
            (
                asked.content.is_none(),
                size,
                format!("files[{index}].content"),
            )
        });
        let (kept, new): (Vec<_>, Vec<_>) = values.chain(contents).partition(|(kept, ..)| *kept);
        let mut total: usize = kept.iter().map(|(_, size, _)| size).sum();
        let text = (false, self.file.len(), "file".to_owned());
        for (_, size, field) in std::iter::once(text).chain(new) {
            total += size;
            if total > SET_LIMIT {
                return Err(KeelError::validation(ERROR_TOTAL)
                    .field(field)
                    .param("limit", SET_LIMIT / (1024 * 1024)));
            }
        }
        Ok(())
    }

    fn variables(&self, stored: &Stored) -> Result<Vec<Taken<Variable>>> {
        self.variables
            .iter()
            .enumerate()
            .map(|(index, given)| {
                let row = stored.variable(&given.name);
                let was_secret = row.is_some_and(|row| row.sealed.is_some());
                let value = match (&given.value, row) {
                    (Some(value), _) => value.expose().to_owned(),
                    (None, Some(row)) => {
                        refuse_reveal(was_secret, given.secret, || {
                            format!("variables[{index}].value")
                        })?;
                        stored.value(row)?
                    }
                    (None, None) => {
                        return Err(missing(format!("variables[{index}].value")));
                    }
                };
                let same = was_secret == given.secret
                    && row.is_some_and(|row| {
                        given.value.is_none() || stored.value(row).is_ok_and(|old| old == value)
                    });
                Ok(Taken {
                    fate: Fate::of(row.is_some(), same),
                    item: Variable {
                        name: given.name.clone(),
                        value,
                        secret: given.secret,
                    },
                })
            })
            .collect()
    }

    fn files(&self, stored: &Stored) -> Result<Vec<Taken<HeldFile>>> {
        self.files
            .iter()
            .enumerate()
            .map(|(index, given)| {
                let row = stored.file(&given.name);
                let was_secret = row.is_some_and(|row| row.secret);
                let content = match (&given.content, row) {
                    (Some(content), _) => content.expose().as_bytes().to_vec(),
                    (None, Some(row)) => {
                        refuse_reveal(was_secret, given.secret, || {
                            format!("files[{index}].content")
                        })?;
                        stored.content(row)?
                    }
                    (None, None) => {
                        return Err(missing(format!("files[{index}].content")));
                    }
                };
                let same = was_secret == given.secret
                    && row.is_some_and(|row| {
                        given.content.is_none()
                            || stored.content(row).is_ok_and(|old| old == content)
                    });
                Ok(Taken {
                    fate: Fate::of(row.is_some(), same),
                    item: HeldFile {
                        name: given.name.clone(),
                        content,
                        secret: given.secret,
                    },
                })
            })
            .collect()
    }
}

fn length(given: Option<&Secret>) -> usize {
    given.map_or(0, |given| given.expose().len())
}

fn within(length: usize, limit: usize, field: &str) -> Result<()> {
    if length <= limit {
        return Ok(());
    }
    Err(KeelError::validation(ERROR_LARGE)
        .field(field)
        .param("limit", limit / 1024))
}

fn refuse_reveal(was: bool, wanted: bool, field: impl FnOnce() -> String) -> Result<()> {
    if was && !wanted {
        return Err(KeelError::validation(ERROR_REVEAL).field(field()));
    }
    Ok(())
}

fn missing(field: String) -> KeelError {
    KeelError::validation(ERROR_MISSING).field(field)
}
