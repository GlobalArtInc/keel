use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::fault::Fault;

const SECRET_LENGTHS: std::ops::RangeInclusive<usize> = 16..=128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    pub revision: u32,
    pub version: String,
    pub name: String,
    pub category: Category,
    pub website: String,
    pub license: String,
    pub memory: Memory,
    pub disk: u64,
    pub fields: Vec<Field>,
    pub variables: BTreeMap<String, Variable>,
    pub files: Vec<AppFile>,
    pub publish: Publish,
    pub copy: Backup,
    pub update: Update,
    pub setup: String,
    pub compose: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Site,
    Files,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Memory {
    pub least: u64,
    pub advised: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub kind: FieldKind,
    pub max: Option<u16>,
    pub default: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Login,
    Email,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable {
    pub origin: Origin,
    pub setup_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    Domain,
    Port,
    Field { field: String },
    Generated { length: usize, shown_to_admin: bool },
    Given { value: String },
}

#[derive(Deserialize)]
struct Composed {
    services: BTreeMap<String, Composing>,
}

#[derive(Deserialize)]
struct Composing {
    image: String,
}

impl App {
    pub(crate) fn images(&self) -> Result<Vec<String>, serde_yaml_ng::Error> {
        let mut images = Vec::new();
        for text in [&self.setup, &self.compose] {
            for image in images_of(text)? {
                if !images.contains(&image) {
                    images.push(image);
                }
            }
        }
        Ok(images)
    }
}

pub(crate) fn images_of(text: &str) -> Result<Vec<String>, serde_yaml_ng::Error> {
    let composed: Composed = serde_yaml_ng::from_str(text)?;
    let services = composed.services.into_values();
    Ok(services.map(|service| service.image).collect())
}

impl Variable {
    #[must_use]
    pub fn is_secret(&self) -> bool {
        matches!(self.origin, Origin::Generated { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFile {
    pub name: String,
    pub setup_only: bool,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publish {
    pub service: String,
    pub port: u16,
    pub sign_in: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    pub volumes: Vec<String>,
    pub stop: bool,
    #[serde(default)]
    pub skip: Vec<Skipped>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub from: u32,
    pub major: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub id: String,
    pub revision: u32,
    version: String,
    name: String,
    category: Category,
    website: String,
    license: String,
    memory: Memory,
    disk: u64,
    fields: Vec<Field>,
    variables: BTreeMap<String, Described>,
    files: Vec<Listed>,
    publish: Publish,
    copy: Backup,
    update: Update,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Described {
    from: Kind,
    field: Option<String>,
    length: Option<usize>,
    show: Option<Show>,
    phase: Option<Phase>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Domain,
    Port,
    Field,
    Generated,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Show {
    Admin,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Setup,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    name: String,
    phase: Option<Phase>,
}

impl Manifest {
    pub(crate) fn into_app(
        self,
        shipped: &[(&str, &str)],
        setup: &str,
        compose: &str,
        faults: &mut Vec<Fault>,
    ) -> App {
        let mut names = BTreeSet::new();
        for field in &self.fields {
            if !names.insert(field.name.as_str()) {
                faults.push(Fault::FieldTwice {
                    name: field.name.clone(),
                });
            }
            if field.kind == FieldKind::Login && field.default.is_some() {
                faults.push(Fault::LoginDefault {
                    name: field.name.clone(),
                });
            }
        }
        let mut variables = BTreeMap::new();
        for (name, described) in self.variables {
            match described.origin(&names) {
                Some(origin) => {
                    let setup_only = described.phase.is_some();
                    variables.insert(name, Variable { origin, setup_only });
                }
                None => faults.push(Fault::Variable { name }),
            }
        }
        let mut files = Vec::new();
        for listed in self.files {
            match shipped.iter().find(|(name, _)| *name == listed.name) {
                Some((_, content)) => files.push(AppFile {
                    name: listed.name,
                    setup_only: listed.phase.is_some(),
                    content: (*content).to_owned(),
                }),
                None => faults.push(Fault::MissingFile { name: listed.name }),
            }
        }
        App {
            id: self.id,
            revision: self.revision,
            version: self.version,
            name: self.name,
            category: self.category,
            website: self.website,
            license: self.license,
            memory: self.memory,
            disk: self.disk,
            fields: self.fields,
            variables,
            files,
            publish: self.publish,
            copy: self.copy,
            update: self.update,
            setup: setup.to_owned(),
            compose: compose.to_owned(),
        }
    }
}

impl Described {
    fn origin(&self, fields: &BTreeSet<&str>) -> Option<Origin> {
        match (self.from, &self.field, self.length, self.show) {
            (Kind::Domain, None, None, None) => Some(Origin::Domain),
            (Kind::Port, None, None, None) => Some(Origin::Port),
            (Kind::Field, Some(field), None, None) if fields.contains(field.as_str()) => {
                Some(Origin::Field {
                    field: field.clone(),
                })
            }
            (Kind::Generated, None, Some(length), show) if SECRET_LENGTHS.contains(&length) => {
                Some(Origin::Generated {
                    length,
                    shown_to_admin: show.is_some(),
                })
            }
            _ => None,
        }
    }
}
