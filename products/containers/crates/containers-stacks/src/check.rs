use keel::prelude::*;
use keel::sdk::tokio::sync::Semaphore;
use keel::sdk::tokio::task;
use keel_containers_compose::{
    Action as Step, Change, Input, Mount, Note, Partly, Port, Service, Source, Stack, StoredFile,
    Thing, Variable, changes, read, read_partly,
};
use keel_containers_rules::names::Digest;

use crate::refusal::{Refusals, Refused, told};
use crate::stored::{HeldFile, Snapshot};

pub(crate) const ERROR_READER: &str = "containers.stack.error.reader";
const AT_ONCE: usize = 2;

static READING: Semaphore = Semaphore::const_new(AT_ONCE);

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackChecked",
    rename_all = "camelCase"
)]
pub(crate) struct Checked {
    applicable: bool,
    refusals: Vec<Refused>,
    services: Vec<ServiceRow>,
    missing_variables: Vec<String>,
    missing_files: Vec<String>,
    notes: Vec<NoteRow>,
    changes: Option<Vec<ChangeRow>>,
    changes_unknown: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackService",
    rename_all = "camelCase"
)]
struct ServiceRow {
    name: String,
    container: String,
    image: String,
    ports: Vec<PortRow>,
    volumes: Vec<MountRow>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackPort",
    rename_all = "camelCase"
)]
struct PortRow {
    address: Option<String>,
    published: Option<u16>,
    target: u16,
    protocol: &'static str,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackMount",
    rename_all = "camelCase"
)]
struct MountRow {
    kind: &'static str,
    source: String,
    target: String,
    read_only: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackNote",
    rename_all = "camelCase"
)]
struct NoteRow {
    key: &'static str,
    line: usize,
    column: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackChange",
    rename_all = "camelCase"
)]
struct ChangeRow {
    thing: &'static str,
    action: &'static str,
    name: String,
    service: Option<String>,
    reasons: Vec<ReasonRow>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackChangeReason",
    rename_all = "camelCase"
)]
struct ReasonRow {
    field: &'static str,
    name: Option<String>,
    was: Option<String>,
    now: Option<String>,
    hidden: bool,
    line: Option<usize>,
}

impl Checked {
    pub(crate) fn refuse_unsaved(&self) -> Result<()> {
        match self.refusals.iter().find_map(Refused::unsaved) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

pub(crate) struct Text {
    pub(crate) name: String,
    pub(crate) text: String,
    pub(crate) variables: Vec<Variable>,
    pub(crate) files: Vec<HeldFile>,
}

impl Text {
    fn read(&self) -> Result<Stack, Partly> {
        let marks: Vec<Digest> = self
            .files
            .iter()
            .map(|file| Digest::of(&file.content))
            .collect();
        let files: Vec<StoredFile<'_>> = self
            .files
            .iter()
            .zip(&marks)
            .map(|(file, mark)| StoredFile {
                name: &file.name,
                content: &file.content,
                sha256: mark.hex(),
                secret: file.secret,
            })
            .collect();
        read_partly(&Input {
            text: &self.text,
            name: &self.name,
            variables: &self.variables,
            files: &files,
            adopting: false,
        })
    }
}

pub(crate) async fn check(draft: Text, applied: Option<Snapshot>) -> Result<Checked> {
    let permit = READING
        .acquire()
        .await
        .map_err(|error| KeelError::internal(ERROR_READER).source(error))?;
    task::spawn_blocking(move || {
        let checked = answer(&draft, applied.as_ref());
        drop(permit);
        checked
    })
    .await
    .map_err(|_| KeelError::internal(ERROR_READER))
}

fn answer(draft: &Text, applied: Option<&Snapshot>) -> Checked {
    let stack = match draft.read() {
        Ok(stack) if stack.name == draft.name => stack,
        Ok(stack) => {
            let refusals = Refusals {
                list: vec![Refused::other_name(&stack, &draft.name)],
                variables: Vec::new(),
                files: Vec::new(),
            };
            return refused(refusals, &stack.services, &stack.notes);
        }
        Err(partly) => return refused(told(partly.refusals), &partly.services, &partly.notes),
    };
    let changes = applied.map(|applied| compare(draft, &stack, applied));
    Checked {
        applicable: true,
        refusals: Vec::new(),
        services: stack.services.iter().map(service).collect(),
        missing_variables: Vec::new(),
        missing_files: Vec::new(),
        notes: stack.notes.iter().map(note).collect(),
        changes_unknown: matches!(changes, Some(None)),
        changes: changes.flatten(),
    }
}

fn refused(refusals: Refusals, services: &[Service], notes: &[Note]) -> Checked {
    Checked {
        applicable: false,
        refusals: refusals.list,
        services: services.iter().map(service).collect(),
        missing_variables: refusals.variables,
        missing_files: refusals.files,
        notes: notes.iter().map(note).collect(),
        changes: None,
        changes_unknown: false,
    }
}

fn compare(draft: &Text, stack: &Stack, applied: &Snapshot) -> Option<Vec<ChangeRow>> {
    let files: Vec<StoredFile<'_>> = applied
        .files
        .iter()
        .map(|file| StoredFile {
            name: &file.name,
            content: file.content.as_deref().unwrap_or_default().as_bytes(),
            sha256: &file.sha256,
            secret: file.secret,
        })
        .collect();
    let variables: Vec<Variable> = applied
        .variables
        .iter()
        .map(|variable| Variable {
            name: variable.name.clone(),
            value: variable.value.clone(),
            secret: variable.secret,
        })
        .collect();
    let before = read(&Input {
        text: &applied.file,
        name: &draft.name,
        variables: &variables,
        files: &files,
        adopting: false,
    })
    .ok()
    .filter(|before| before.name == draft.name && !lacks_content(before, applied))?;
    Some(changes(&before, stack).into_iter().map(change).collect())
}

fn lacks_content(stack: &Stack, applied: &Snapshot) -> bool {
    let mut settings = stack.services.iter().flat_map(|found| &found.env_files);
    settings.any(|settings| {
        let mut files = applied.files.iter();
        files.any(|file| file.name == settings.name && file.content.is_none())
    })
}

fn service(service: &Service) -> ServiceRow {
    ServiceRow {
        name: service.name.clone(),
        container: service.container.clone(),
        image: service.image.given.clone(),
        ports: service.ports.iter().map(port).collect(),
        volumes: service.mounts.iter().map(mount).collect(),
    }
}

fn port(port: &Port) -> PortRow {
    PortRow {
        address: port.address.map(|address| address.to_string()),
        published: port.published,
        target: port.target,
        protocol: port.protocol.as_str(),
    }
}

fn mount(mount: &Mount) -> MountRow {
    let (kind, source) = match &mount.source {
        Source::Volume { name, .. } => ("volume", name),
        Source::File { name, .. } => ("file", name),
        Source::Content { section, key } => (section.as_str(), key),
        Source::Folder { name } => ("folder", name),
        Source::ServerFolder { path } => ("server_folder", path),
    };
    MountRow {
        kind,
        source: source.clone(),
        target: mount.target.clone(),
        read_only: mount.read_only,
    }
}

fn note(note: &Note) -> NoteRow {
    NoteRow {
        key: note.key,
        line: note.line,
        column: note.column,
    }
}

fn change(change: Change) -> ChangeRow {
    ChangeRow {
        thing: match change.thing {
            Thing::Container => "container",
            Thing::Volume => "volume",
            Thing::Network => "network",
        },
        action: match change.action {
            Step::Create => "create",
            Step::Recreate => "recreate",
            Step::Keep => "keep",
            Step::Remove => "remove",
            Step::Unneeded => "unneeded",
        },
        name: change.name,
        service: change.service,
        reasons: change
            .reasons
            .into_iter()
            .map(|reason| ReasonRow {
                field: reason.field,
                name: reason.name,
                was: reason.was,
                now: reason.now,
                hidden: reason.hidden,
                line: reason.line,
            })
            .collect(),
    }
}
