use keel_containers_rules::gate::{
    EngineOperation as Whole, Operation as Op, allowed, allowed_on_engine,
};
use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{Kind, Reason, Verdict, classify};
use keel_containers_rules::taint::{Seen, Taint, Touched, Uses};
use serde_json::json;

use super::{bounds, facts, network, path};

fn a_reason() -> Reason {
    let answer = json!({});
    let verdict = classify(Engine::Docker, &answer, None, &facts(&answer));
    verdict.reasons[0].clone()
}

fn container(engine: Engine, kind: Kind, shared_ids: bool) -> Seen {
    let mut uses = Uses::default();
    uses.volumes.insert("v".to_owned());
    uses.networks.insert("n".to_owned());
    Seen {
        engine,
        id: "c".repeat(64),
        name: "c".to_owned(),
        verdict: Verdict {
            kind,
            reasons: match kind {
                Kind::Violator => vec![a_reason()],
                Kind::Own | Kind::Foreign => Vec::new(),
            },
            shared_ids,
            drifted: false,
        },
        uses,
    }
}

const Y: bool = true;
const N: bool = false;

const PREVIOUS: &str = "0123";

#[test]
fn every_cell_of_the_table() {
    let table: &[(Op<'_>, [bool; 3], [bool; 3])] = &[
        (Op::List, [Y, Y, Y], [Y, Y, Y]),
        (Op::Get, [Y, Y, Y], [Y, Y, Y]),
        (Op::Samples, [Y, Y, Y], [Y, Y, Y]),
        (Op::Logs, [Y, Y, Y], [Y, Y, Y]),
        (Op::EnvRead, [Y, Y, N], [Y, Y, N]),
        (Op::Stop, [Y, Y, Y], [Y, Y, Y]),
        (Op::Start, [Y, Y, Y], [N, Y, Y]),
        (Op::Restart, [Y, Y, Y], [N, Y, Y]),
        (Op::Terminal, [Y, Y, N], [N, N, N]),
        (
            Op::TerminalResize {
                same_connection: true,
            },
            [Y, Y, N],
            [N, N, N],
        ),
        (
            Op::TerminalResize {
                same_connection: false,
            },
            [N, N, N],
            [N, N, N],
        ),
        (Op::Create, [Y, N, N], [N, N, N]),
        (Op::Adopt, [N, Y, N], [N, N, N]),
        (Op::UpdateStart, [Y, N, N], [N, N, N]),
        (Op::Recreate, [Y, N, N], [N, N, N]),
        (
            Op::UpdateRevert {
                to: PREVIOUS,
                recorded: Some(PREVIOUS),
            },
            [Y, N, N],
            [N, N, N],
        ),
        (
            Op::UpdateRevert {
                to: PREVIOUS,
                recorded: Some("4567"),
            },
            [N, N, N],
            [N, N, N],
        ),
        (
            Op::UpdateRevert {
                to: PREVIOUS,
                recorded: None,
            },
            [N, N, N],
            [N, N, N],
        ),
        (Op::UpdateState, [Y, N, N], [Y, N, N]),
        (Op::OpState, [Y, N, N], [Y, N, N]),
        (Op::Remove { stopped: true }, [Y, Y, N], [Y, Y, N]),
        (Op::Remove { stopped: false }, [Y, N, N], [Y, N, N]),
        (Op::FilePut, [Y, N, N], [N, N, N]),
        (Op::FileRemove, [Y, N, N], [N, N, N]),
        (Op::FolderCreate, [Y, N, N], [N, N, N]),
    ];
    let taint = Taint::of(&[], &[network("n")], &Touched::default(), &bounds());
    let mut accepting = bounds();
    accepting.accept_shared_ids = true;
    for (operation, separate, shared) in table {
        for engine in [Engine::Docker, Engine::PodmanLibpod] {
            let kinds = [Kind::Own, Kind::Foreign, Kind::Violator];
            for (index, kind) in kinds.into_iter().enumerate() {
                let ask = |shared_ids, bounds: &_| {
                    allowed(
                        *operation,
                        &container(engine, kind, shared_ids),
                        &taint,
                        bounds,
                    )
                    .is_ok()
                };
                let adopts = *operation == Op::Adopt
                    && engine == Engine::PodmanLibpod
                    && kind == Kind::Foreign;
                let case = format!("{operation:?} {engine:?} {kind}");
                assert_eq!(ask(false, &bounds()), separate[index], "{case}");
                assert_eq!(
                    ask(true, &bounds()),
                    shared[index] || adopts,
                    "{case}, shared"
                );
                assert_eq!(ask(true, &accepting), separate[index], "{case}, accepted");
            }
        }
    }
}

#[test]
fn what_starts_is_checked_first() {
    let bounds = bounds();
    let mut touched = Touched::default();
    touched.volumes.insert("v".to_owned());
    let mut neighbour = container(Engine::Docker, Kind::Violator, false);
    neighbour.id = "d".repeat(64);
    let tainted = Taint::of(&[neighbour], &[network("n")], &touched, &bounds);
    let clean = Taint::of(&[], &[network("n")], &Touched::default(), &bounds);
    let revert = Op::UpdateRevert {
        to: PREVIOUS,
        recorded: Some(PREVIOUS),
    };
    for (operation, kind) in [
        (Op::Start, Kind::Own),
        (Op::Restart, Kind::Own),
        (Op::Create, Kind::Own),
        (Op::UpdateStart, Kind::Own),
        (Op::Recreate, Kind::Own),
        (revert, Kind::Own),
        (Op::Start, Kind::Foreign),
        (Op::Restart, Kind::Foreign),
        (Op::Terminal, Kind::Foreign),
        (Op::Adopt, Kind::Foreign),
        (Op::Start, Kind::Violator),
        (Op::Restart, Kind::Violator),
    ] {
        let case = format!("{operation:?} {kind}");
        let mut container = container(Engine::Docker, kind, false);
        assert!(
            allowed(operation, &container, &clean, &bounds).is_ok(),
            "{case}"
        );
        assert!(
            allowed(operation, &container, &tainted, &bounds).is_err(),
            "{case}"
        );
        container.verdict.drifted = kind != Kind::Own;
        let drifted = allowed(operation, &container, &clean, &bounds);
        let stands = kind == Kind::Own || operation == Op::Adopt;
        assert_eq!(drifted.is_ok(), stands, "{case}, drifted");
        if kind == Kind::Own {
            container.verdict.reasons = vec![a_reason()];
            let denied = allowed(operation, &container, &clean, &bounds).expect_err(&case);
            assert_eq!(denied.key, "containers.denied.policy");
            assert_eq!(denied.params["why"], a_reason().key);
        }
    }
}

#[test]
fn every_cell_of_the_table_of_the_engine() {
    let mut user = container(Engine::Docker, Kind::Foreign, false);
    user.uses.folders.insert(path("/srv/containers/a/data"));
    let networks = [network("n"), network("free")];
    let taint = Taint::of(&[user], &networks, &Touched::default(), &bounds());
    for (operation, wanted) in [
        (Whole::EngineInfo, ""),
        (Whole::Usage, ""),
        (Whole::ImageList, ""),
        (Whole::VolumeList, ""),
        (Whole::NetworkList, ""),
        (Whole::ImagePull, ""),
        (
            Whole::ImageRemove {
                used_by: None,
                kept_for: None,
            },
            "",
        ),
        (
            Whole::ImageRemove {
                used_by: Some("c"),
                kept_for: None,
            },
            "in_use",
        ),
        (
            Whole::ImageRemove {
                used_by: None,
                kept_for: Some("c"),
            },
            "previous_image",
        ),
        (
            Whole::VolumeCreate {
                driver: "local",
                has_options: false,
            },
            "",
        ),
        (
            Whole::VolumeCreate {
                driver: "local",
                has_options: true,
            },
            "options",
        ),
        (
            Whole::VolumeCreate {
                driver: "nfs",
                has_options: false,
            },
            "driver",
        ),
        (
            Whole::NetworkCreate {
                driver: "bridge",
                has_options: false,
            },
            "",
        ),
        (
            Whole::NetworkCreate {
                driver: "bridge",
                has_options: true,
            },
            "options",
        ),
        (
            Whole::NetworkCreate {
                driver: "macvlan",
                has_options: false,
            },
            "driver",
        ),
        (
            Whole::VolumeRemove {
                name: "free",
                made_by_keel: true,
            },
            "",
        ),
        (
            Whole::VolumeRemove {
                name: "free",
                made_by_keel: false,
            },
            "not_keel",
        ),
        (
            Whole::VolumeRemove {
                name: "v",
                made_by_keel: true,
            },
            "in_use",
        ),
        (
            Whole::NetworkRemove {
                id: "free-id",
                made_by_keel: true,
            },
            "",
        ),
        (
            Whole::NetworkRemove {
                id: "free-id",
                made_by_keel: false,
            },
            "not_keel",
        ),
        (
            Whole::NetworkRemove {
                id: "n-id",
                made_by_keel: true,
            },
            "in_use",
        ),
        (Whole::EngineRestart, ""),
    ] {
        let found = allowed_on_engine(operation, &taint)
            .map_or_else(|denied| denied.key.to_owned(), |()| String::new());
        let wanted = match wanted {
            "" => String::new(),
            key => format!("containers.denied.{key}"),
        };
        assert_eq!(found, wanted, "{operation:?}");
    }

    let mut changed = container(Engine::Docker, Kind::Violator, false);
    changed.verdict.drifted = true;
    let taint = Taint::of(&[changed], &networks, &Touched::default(), &bounds());
    let denied = allowed_on_engine(Whole::EngineRestart, &taint).expect_err("ours, now a violator");
    assert_eq!(denied.key, "containers.denied.engine_restart");
    assert_eq!(denied.params["container"], "c");
}
