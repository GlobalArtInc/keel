use std::collections::BTreeMap;

use serde::Serialize;

use crate::inspect::Engine;
use crate::kind::{Bounds, Kind, Reason};
use crate::taint::{Neighbour, Resource, Seen, Taint};

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Denied {
    pub key: &'static str,
    pub params: BTreeMap<&'static str, String>,
}

impl Denied {
    fn new(key: &'static str) -> Self {
        Self {
            key,
            params: BTreeMap::new(),
        }
    }

    fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.params.insert(name, value.into());
        self
    }

    fn because(mut self, reasons: &[Reason]) -> Self {
        if let Some(reason) = reasons.first() {
            for (name, value) in &reason.params {
                self.params.entry(name).or_insert_with(|| value.clone());
            }
            self.params.insert("why", reason.key.to_owned());
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation<'a> {
    List,
    Get,
    Samples,
    Logs,
    EnvRead,
    FileRead,
    Stop,
    Start,
    Restart,
    Terminal,
    TerminalResize {
        same_connection: bool,
    },
    Create,
    Adopt {
        target: &'a Seen,
    },
    UpdateStart {
        target: &'a Seen,
    },
    Recreate {
        target: &'a Seen,
    },
    Change {
        target: &'a Seen,
    },
    UpdateRevert {
        target: &'a Seen,
        recorded: Option<&'a str>,
    },
    UpdateState,
    OpState,
    Remove {
        stopped: bool,
    },
    FilePut,
    FileRemove,
    FolderCreate,
}

impl<'a> Operation<'a> {
    fn target(self) -> Option<&'a Seen> {
        match self {
            Self::Adopt { target }
            | Self::UpdateStart { target }
            | Self::Recreate { target }
            | Self::Change { target }
            | Self::UpdateRevert { target, .. } => Some(target),
            Self::List
            | Self::Get
            | Self::Samples
            | Self::Logs
            | Self::EnvRead
            | Self::FileRead
            | Self::Stop
            | Self::Start
            | Self::Restart
            | Self::Terminal
            | Self::TerminalResize { .. }
            | Self::Create
            | Self::UpdateState
            | Self::OpState
            | Self::Remove { .. }
            | Self::FilePut
            | Self::FileRemove
            | Self::FolderCreate => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Cell {
    Yes,
    Checked,
    Reversed,
    If(bool, &'static str),
    CheckedIf(bool, &'static str),
    No(&'static str),
}

#[derive(Clone, Copy)]
enum Shared {
    Yes,
    No,
    NotOwn,
    Podman,
}

struct Row {
    own: Cell,
    foreign: Cell,
    violator: Cell,
    shared: Shared,
}

const fn row(own: Cell, foreign: Cell, violator: Cell, shared: Shared) -> Row {
    Row {
        own,
        foreign,
        violator,
        shared,
    }
}

const ADOPT_FIRST: Cell = Cell::No("containers.denied.adopt_first");
const NOT_KEEL: Cell = Cell::No("containers.denied.not_keel");
const VIOLATOR: Cell = Cell::No("containers.denied.violator");

fn rights(operation: Operation<'_>) -> Row {
    match operation {
        Operation::List
        | Operation::Get
        | Operation::Samples
        | Operation::Logs
        | Operation::Stop => row(Cell::Yes, Cell::Yes, Cell::Yes, Shared::Yes),
        Operation::EnvRead => row(Cell::Yes, Cell::Yes, VIOLATOR, Shared::Yes),
        Operation::Start | Operation::Restart => {
            row(Cell::Checked, Cell::Checked, Cell::Reversed, Shared::NotOwn)
        }
        Operation::Terminal => row(Cell::Yes, Cell::Checked, VIOLATOR, Shared::No),
        Operation::TerminalResize { same_connection } => {
            let session = Cell::If(same_connection, "containers.denied.other_session");
            row(session, session, VIOLATOR, Shared::No)
        }
        Operation::Create => row(Cell::Checked, NOT_KEEL, VIOLATOR, Shared::No),
        Operation::Adopt { .. } => row(
            Cell::No("containers.denied.already_keel"),
            Cell::Checked,
            VIOLATOR,
            Shared::Podman,
        ),
        Operation::UpdateStart { .. } | Operation::Recreate { .. } | Operation::Change { .. } => {
            row(Cell::Checked, ADOPT_FIRST, VIOLATOR, Shared::No)
        }
        Operation::UpdateRevert { target, recorded } => row(
            Cell::CheckedIf(
                !target.id.is_empty() && recorded == Some(target.id.as_str()),
                "containers.denied.not_previous",
            ),
            NOT_KEEL,
            VIOLATOR,
            Shared::No,
        ),
        Operation::FileRead | Operation::UpdateState | Operation::OpState => {
            row(Cell::Yes, NOT_KEEL, VIOLATOR, Shared::Yes)
        }
        Operation::Remove { stopped } => row(
            Cell::Yes,
            Cell::If(stopped, "containers.denied.running"),
            VIOLATOR,
            Shared::Yes,
        ),
        Operation::FilePut | Operation::FileRemove | Operation::FolderCreate => {
            row(Cell::Yes, NOT_KEEL, VIOLATOR, Shared::No)
        }
    }
}

pub fn allowed(
    operation: Operation<'_>,
    container: &Seen,
    taint: &Taint,
    bounds: &Bounds,
) -> Result<(), Denied> {
    let verdict = &container.verdict;
    let row = rights(operation);
    let cell = match verdict.kind {
        Kind::Own => row.own,
        Kind::Foreign => row.foreign,
        Kind::Violator => row.violator,
    };
    let checked = match cell {
        Cell::Yes | Cell::If(true, _) => false,
        Cell::Checked | Cell::CheckedIf(true, _) => true,
        Cell::Reversed => {
            violator_may_start(container, taint)?;
            false
        }
        Cell::If(false, key) | Cell::CheckedIf(false, key) | Cell::No(key) => {
            let denied = Denied::new(key);
            return Err(match verdict.kind {
                Kind::Violator => denied.because(&verdict.reasons),
                Kind::Own | Kind::Foreign => denied,
            });
        }
    };
    if verdict.shared_ids && !bounds.accept_shared_ids {
        let passes = match row.shared {
            Shared::Yes => true,
            Shared::No => false,
            Shared::NotOwn => verdict.kind != Kind::Own,
            Shared::Podman => container.engine == Engine::PodmanLibpod,
        };
        if !passes {
            return Err(Denied::new("containers.denied.shared_ids"));
        }
    }
    if checked {
        if verdict.drifted && !matches!(operation, Operation::Adopt { .. }) {
            return Err(Denied::new("containers.denied.drifted"));
        }
        may_run(container, taint)?;
    }
    match operation.target() {
        Some(target) => may_become(target, container, taint, bounds),
        None => Ok(()),
    }
}

fn may_run(container: &Seen, taint: &Taint) -> Result<(), Denied> {
    let reasons = &container.verdict.reasons;
    if !reasons.is_empty() {
        return Err(Denied::new("containers.denied.policy").because(reasons));
    }
    taint
        .neighbour(container)
        .map_or(Ok(()), |neighbour| Err(refused_by(neighbour)))
}

fn may_become(
    target: &Seen,
    container: &Seen,
    taint: &Taint,
    bounds: &Bounds,
) -> Result<(), Denied> {
    let verdict = &target.verdict;
    if target.id == container.id {
        return Err(Denied::new("containers.denied.no_target"));
    }
    match verdict.kind {
        Kind::Own => {}
        Kind::Foreign => return Err(Denied::new("containers.denied.not_keel")),
        Kind::Violator => {
            return Err(Denied::new("containers.denied.violator").because(&verdict.reasons));
        }
    }
    if verdict.shared_ids && !bounds.accept_shared_ids {
        return Err(Denied::new("containers.denied.shared_ids"));
    }
    may_run(target, taint)
}

fn violator_may_start(violator: &Seen, taint: &Taint) -> Result<(), Denied> {
    if violator.verdict.drifted {
        return Err(Denied::new("containers.denied.drifted").because(&violator.verdict.reasons));
    }
    taint
        .may_start_foreign_violator(violator)
        .map_err(reached_by)
}

fn refused_by(neighbour: Neighbour) -> Denied {
    named(
        neighbour,
        [
            "containers.denied.neighbour_volume",
            "containers.denied.neighbour_folder",
            "containers.denied.neighbour_network",
            "containers.denied.neighbour_container",
        ],
    )
}

fn reached_by(neighbour: Neighbour) -> Denied {
    named(
        neighbour,
        [
            "containers.denied.reached_volume",
            "containers.denied.reached_folder",
            "containers.denied.reached_network",
            "containers.denied.reached_container",
        ],
    )
}

fn named(neighbour: Neighbour, keys: [&'static str; 4]) -> Denied {
    let [volume, folder, network, container] = keys;
    let (key, resource) = match neighbour.resource {
        Resource::Volume(name) => (volume, name),
        Resource::Folder(path) => (folder, path),
        Resource::Network(name) => (network, name),
        Resource::Container(name) => (container, name),
    };
    let mut denied = Denied::new(key).with("resource", resource);
    if let Some(name) = neighbour.container {
        denied = denied.with("neighbour", name);
    }
    denied.because(&neighbour.reasons)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EngineOperation<'a> {
    EngineInfo,
    Usage,
    ImageList,
    VolumeList,
    NetworkList,
    ImagePull,
    ImageRemove {
        used_by: Option<&'a str>,
        kept_for: Option<&'a str>,
    },
    VolumeCreate {
        driver: &'a str,
        has_options: bool,
    },
    NetworkCreate {
        driver: &'a str,
        has_options: bool,
    },
    VolumeRemove {
        name: &'a str,
        made_by_keel: bool,
    },
    NetworkRemove {
        id: &'a str,
        made_by_keel: bool,
    },
    EngineRestart,
}

pub fn allowed_on_engine(operation: EngineOperation<'_>, taint: &Taint) -> Result<(), Denied> {
    match operation {
        EngineOperation::EngineInfo
        | EngineOperation::Usage
        | EngineOperation::ImageList
        | EngineOperation::VolumeList
        | EngineOperation::NetworkList
        | EngineOperation::ImagePull => Ok(()),
        EngineOperation::ImageRemove { used_by, kept_for } => match (used_by, kept_for) {
            (Some(container), _) => Err(in_use(container)),
            (None, Some(container)) => {
                Err(Denied::new("containers.denied.previous_image").with("container", container))
            }
            (None, None) => Ok(()),
        },
        EngineOperation::VolumeCreate {
            driver,
            has_options,
        } => plain(driver == "local", driver, has_options),
        EngineOperation::NetworkCreate {
            driver,
            has_options,
        } => plain(driver == "bridge", driver, has_options),
        EngineOperation::VolumeRemove { name, made_by_keel } => {
            free(made_by_keel, taint.user_of_volume(name))
        }
        EngineOperation::NetworkRemove { id, made_by_keel } => {
            free(made_by_keel, taint.user_of_network(id))
        }
        EngineOperation::EngineRestart => {
            for violator in taint.violators() {
                if let Err(denied) = violator_may_start(violator, taint) {
                    return Err(Denied {
                        key: "containers.denied.engine_restart",
                        params: denied.params,
                    }
                    .with("container", violator.name.as_str())
                    .with("denied", denied.key));
                }
            }
            Ok(())
        }
    }
}

fn plain(known: bool, driver: &str, has_options: bool) -> Result<(), Denied> {
    if !known {
        return Err(Denied::new("containers.denied.driver").with("driver", driver));
    }
    if has_options {
        return Err(Denied::new("containers.denied.options"));
    }
    Ok(())
}

fn free(made_by_keel: bool, user: Option<&Seen>) -> Result<(), Denied> {
    if !made_by_keel {
        return Err(Denied::new("containers.denied.not_keel"));
    }
    user.map_or(Ok(()), |user| Err(in_use(&user.name)))
}

fn in_use(container: &str) -> Denied {
    Denied::new("containers.denied.in_use").with("container", container)
}
