use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel::sdk::tokio::sync::Semaphore;
use keel::sdk::tokio::task;
use keel_containers_compose::{
    Action, Change, Condition, Input, Mount, Note, Partly, Port, Reason, Service, Source, Stack,
    StoredFile, Thing, Variable, changes, read, read_partly,
};
use keel_containers_core::api::{Present, Until};
use keel_containers_rules::names::{Digest, RunAs};
use keel_containers_rules::spec::Restart;

use crate::deeds::{Deed, deed_of};
use crate::entity::stack;
use crate::opens::{OpenRow, opens};
use crate::ready::{Folder, Ready, Turn, ports_of, service_of, turn_of};
use crate::refusal::{Refusals, Refused, told};
use crate::sight::{Message, Sight};
use crate::spec::{Described, Whole, restart_of, translated};
use crate::stored::{HeldFile, Placed, Snapshot, Stored};
use crate::websites::WebsiteRow;

pub(crate) const ERROR_READER: &str = "containers.stack.error.reader";
const CONTAINER: &str = "container";
const VOLUME: &str = "volume";
const NETWORK: &str = "network";
const KEEP: &str = "keep";
const CREATE: &str = "create";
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
    pub(crate) blocked: Vec<Message>,
    services: Vec<ServiceRow>,
    missing_variables: Vec<String>,
    missing_files: Vec<String>,
    notes: Vec<NoteRow>,
    folders: Vec<Folder>,
    changes: Option<Vec<ChangeRow>>,
    changes_unknown: bool,
    pub(crate) websites: Vec<WebsiteRow>,
    pub(crate) opens: Vec<OpenRow>,
    pub(crate) unrecorded: bool,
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
    why: Option<&'static str>,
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

impl ChangeRow {
    fn of(thing: &'static str, action: &'static str, name: &str) -> Self {
        Self {
            thing,
            action,
            name: name.to_owned(),
            service: None,
            why: None,
            reasons: Vec::new(),
        }
    }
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

pub(crate) struct Looked {
    pub(crate) checked: Checked,
    pub(crate) ready: Option<Ready>,
    pub(crate) env_files: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct Applied {
    pub(crate) file: Option<String>,
    pub(crate) stack: Option<Stack>,
}

impl Applied {
    pub(crate) fn service(&self, name: Option<&str>) -> Option<&Service> {
        service_of(self.stack.as_ref()?, name?)
    }

    pub(crate) fn restart(&self, name: Option<&str>) -> Option<Restart> {
        let service = self.service(name);
        service.map(|service| restart_of(service.restart))
    }

    pub(crate) fn volumes(&self) -> Vec<String> {
        let volumes = self.stack.iter().flat_map(|stack| &stack.volumes);
        volumes.map(|volume| volume.name.clone()).collect()
    }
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

impl Looked {
    pub(crate) fn plan(&self, id: &str, revision: i64) -> Result<Option<String>> {
        let ready = self.ready.as_ref();
        let plan = ready.map(|ready| {
            let members = ready.members().into_iter();
            json!({
                "id": id,
                "revision": revision,
                "changes": self.checked.changes,
                "folders": self.checked.folders,
                "websites": self.checked.websites,
                "opens": self.checked.opens,
                "containers": members.map(|one| json!([one.id, one.engine_id])).collect::<Vec<_>>(),
            })
        });
        plan.map(|plan| Ok(Digest::of(&serde_json::to_vec(&plan)?).hex().to_owned()))
            .transpose()
    }

    pub(crate) fn blocked_by(mut self, told: Vec<Message>) -> Self {
        if !told.is_empty() {
            self.ready = None;
        }
        self.checked.blocked.extend(told);
        self
    }
}

pub(crate) async fn look(
    text: Text,
    applied: Option<Snapshot>,
    expected: i32,
    sight: Sight,
) -> Result<Looked> {
    reading(move || answer(text, applied, expected, sight)).await?
}

pub(crate) async fn env_files_in(text: Text) -> Result<BTreeSet<String>> {
    reading(move || env_files_of(&text.read())).await
}

fn env_files_of(read: &Result<Stack, Partly>) -> BTreeSet<String> {
    match read {
        Ok(stack) => {
            let files = stack.services.iter().flat_map(|service| &service.env_files);
            files.map(|file| file.name.clone()).collect()
        }
        Err(partly) => partly.env_files.clone(),
    }
}

pub(crate) async fn applied_of<P>(call: &Call<P>, row: &stack::Model) -> Result<Applied> {
    let cipher = call.require::<dyn SecretCipher>()?;
    match Stored::nothing(cipher).applied(row) {
        Ok(None) => Ok(Applied::default()),
        Ok(Some(snapshot)) => {
            let name = row.name.clone();
            reading(move || Applied {
                stack: former(&name, &snapshot),
                file: Some(snapshot.file),
            })
            .await
        }
        Err(error) => {
            tracing::warn!(
                stack = row.id,
                error = error.key(),
                "what was applied to a stack is not read"
            );
            Ok(Applied::default())
        }
    }
}

async fn reading<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let permit = READING
        .acquire()
        .await
        .map_err(|error| KeelError::internal(ERROR_READER).source(error))?;
    task::spawn_blocking(move || {
        let done = work();
        drop(permit);
        done
    })
    .await
    .map_err(|_| KeelError::internal(ERROR_READER))
}

fn answer(text: Text, applied: Option<Snapshot>, expected: i32, sight: Sight) -> Result<Looked> {
    let read = text.read();
    let env_files = env_files_of(&read);
    let stack = match read {
        Ok(stack) => stack,
        Err(partly) => {
            let whole = Whole::part(&text.name, &partly.services, &text.files);
            let mut refusals = told(partly.refusals);
            refusals.add(translated(&whole)?.refusals);
            return Ok(Looked {
                env_files,
                ..refused(refusals, &whole, &partly.notes, &sight)
            });
        }
    };
    let whole = Whole::of(&text.name, &stack, &text.files);
    let mut found = translated(&whole)?;
    let mut own = mem::take(&mut found.refusals);
    if stack.name != text.name {
        own.insert(0, Refused::other_name(&stack, &text.name));
    }
    if !own.is_empty() {
        let mut refusals = Refusals::default();
        refusals.add(own);
        return Ok(Looked {
            env_files,
            ..refused(refusals, &whole, &stack.notes, &sight)
        });
    }
    let mut blocked = sight.blocked(&whole);
    let before = applied
        .as_ref()
        .and_then(|applied| former(&text.name, applied));
    let changes_unknown = applied.is_some() && before.is_none();
    let nothing = BTreeMap::new();
    let placed = applied.as_ref().map(|applied| &applied.services);
    let members = sight.members(&text.name);
    let turns = turns(&stack, found.services, placed.unwrap_or(&nothing), &members);
    let gone: Vec<Present> = members
        .into_iter()
        .filter(|one| !turns.iter().any(|turn| turn.is_about(one)))
        .cloned()
        .collect();
    let ready = Ready {
        folders: folders(&turns, &stack.order),
        order: stack.order.clone(),
        turns,
        gone,
        before,
        files: found.files,
        volumes: found.volumes,
        networks: found.networks,
        sight,
        text,
    };
    blocked.extend(ready.port_moves());
    let changes = rows(&ready, &stack);
    let opens = opens(&ready);
    let folders = ready.folders.clone();
    let unrecorded = ready.is_unrecorded(applied.as_ref(), expected)?;
    let ready = blocked.is_empty().then_some(ready);
    Ok(Looked {
        checked: Checked {
            applicable: true,
            refusals: Vec::new(),
            services: stack.services.iter().map(service).collect(),
            missing_variables: Vec::new(),
            missing_files: Vec::new(),
            notes: stack.notes.iter().map(note).collect(),
            folders,
            changes: Some(changes),
            changes_unknown,
            websites: Vec::new(),
            opens,
            unrecorded,
            blocked,
        },
        ready,
        env_files,
    })
}

fn refused(refusals: Refusals, whole: &Whole<'_>, notes: &[Note], sight: &Sight) -> Looked {
    Looked {
        checked: Checked {
            applicable: false,
            refusals: refusals.list,
            blocked: sight.blocked(whole),
            services: whole.services.iter().map(service).collect(),
            missing_variables: refusals.variables,
            missing_files: refusals.files,
            notes: notes.iter().map(note).collect(),
            folders: Vec::new(),
            changes: None,
            changes_unknown: false,
            websites: Vec::new(),
            opens: Vec::new(),
            unrecorded: false,
        },
        ready: None,
        env_files: BTreeSet::new(),
    }
}

fn turns(
    stack: &Stack,
    described: Vec<Described>,
    placed: &BTreeMap<String, Placed>,
    members: &[&Present],
) -> Vec<Turn> {
    let turns = stack.services.iter().zip(described);
    turns
        .map(|(service, described)| {
            let placed = placed.get(&service.name);
            let present = present(members, &service.name, placed);
            let (deed, why) = deed_of(&described, placed, present);
            let needs = service.depends_on.iter().filter_map(|one| {
                let until = match one.condition {
                    Condition::ServiceStarted => return None,
                    Condition::ServiceHealthy => Until::Healthy,
                    Condition::ServiceCompletedSuccessfully => Until::Completed,
                };
                Some((one.service.clone(), until))
            });
            Turn {
                needs: needs.collect(),
                ports: ports_of(service),
                present: present.cloned(),
                described,
                deed,
                why,
            }
        })
        .collect()
}

fn present<'m>(
    members: &[&'m Present],
    service: &str,
    placed: Option<&Placed>,
) -> Option<&'m Present> {
    let own: Vec<&Present> = members
        .iter()
        .copied()
        .filter(|one| one.service.as_deref() == Some(service))
        .collect();
    let recorded = placed.and_then(|placed| placed.engine_id.as_ref());
    let is_recorded = |one: &&&Present| recorded.is_some() && one.engine_id.as_ref() == recorded;
    let is_there = |one: &&&Present| one.engine_id.is_some();
    let found = own.iter().find(is_recorded);
    let found = found.or_else(|| own.iter().find(is_there));
    found.or(own.first()).copied()
}

fn folders(turns: &[Turn], order: &[String]) -> Vec<Folder> {
    let mut found: Vec<(Folder, bool)> = Vec::new();
    for turn in order.iter().filter_map(|name| turn_of(turns, name)) {
        let (uid, gid) = owner_of(turn.described.spec.user.as_ref());
        for mount in &turn.described.spec.folders {
            let name = mount.source.folder.as_str();
            match found.iter_mut().find(|(folder, _)| folder.name == name) {
                Some((_, is_needed)) => *is_needed |= turn.deed.makes(),
                None => {
                    let name = name.to_owned();
                    found.push((Folder { name, uid, gid }, turn.deed.makes()));
                }
            }
        }
    }
    let needed = found.into_iter().filter(|(_, is_needed)| *is_needed);
    needed.map(|(folder, _)| folder).collect()
}

fn owner_of(user: Option<&RunAs>) -> (u16, u16) {
    let user = user.map_or("0", RunAs::as_str);
    let (uid, gid) = user.split_once(':').unwrap_or((user, "0"));
    (uid.parse().unwrap_or(0), gid.parse().unwrap_or(0))
}

fn former(name: &str, applied: &Snapshot) -> Option<Stack> {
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
    read(&Input {
        text: &applied.file,
        name,
        variables: &variables,
        files: &files,
        adopting: false,
    })
    .ok()
    .filter(|before| before.name == name && !lacks_content(before, applied))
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

fn rows(ready: &Ready, stack: &Stack) -> Vec<ChangeRow> {
    let told = ready.before.as_ref().map(|before| changes(before, stack));
    let told = told.unwrap_or_default();
    let turns = ready.turns.iter().map(|turn| {
        let service = turn.described.service.as_str();
        let told = told.iter().filter(|_| turn.deed == Deed::Recreate);
        let reasons = told
            .filter(|change| change.service.as_deref() == Some(service))
            .flat_map(|change| &change.reasons);
        ChangeRow {
            service: Some(service.to_owned()),
            why: turn.why.map(|why| why.as_str()),
            reasons: reasons.map(reason).collect(),
            ..ChangeRow::of(
                CONTAINER,
                turn.deed.as_str(),
                turn.described.spec.name.as_str(),
            )
        }
    });
    let gone = ready.gone.iter().map(|one| ChangeRow {
        service: one.service.clone(),
        ..ChangeRow::of(CONTAINER, "remove", &one.name)
    });
    let made = |is_there: bool| if is_there { KEEP } else { CREATE };
    let volumes = ready.volumes.iter();
    let volumes = volumes
        .map(|name| ChangeRow::of(VOLUME, made(ready.has_volume(name.as_str())), name.as_str()));
    let networks = ready.networks.iter();
    let networks = networks.map(|name| {
        ChangeRow::of(
            NETWORK,
            made(ready.has_network(name.as_str())),
            name.as_str(),
        )
    });
    let unneeded = told.iter().filter_map(|change| unneeded(change, ready));
    turns
        .chain(gone)
        .chain(volumes)
        .chain(networks)
        .chain(unneeded)
        .collect()
}

fn unneeded(change: &Change, ready: &Ready) -> Option<ChangeRow> {
    let (thing, is_there) = match change.thing {
        Thing::Volume => (VOLUME, ready.has_volume(&change.name)),
        Thing::Network => (NETWORK, ready.has_network(&change.name)),
        Thing::Container => return None,
    };
    (change.action == Action::Unneeded && is_there)
        .then(|| ChangeRow::of(thing, "unneeded", &change.name))
}

fn reason(reason: &Reason) -> ReasonRow {
    ReasonRow {
        field: reason.field,
        name: reason.name.clone(),
        was: reason.was.clone(),
        now: reason.now.clone(),
        hidden: reason.hidden,
        line: reason.line,
    }
}
