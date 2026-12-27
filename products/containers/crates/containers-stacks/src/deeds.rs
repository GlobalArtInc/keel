use keel_containers_core::api::Present;
use keel_containers_rules::spec::Restart;

use crate::spec::Described;
use crate::stored::Placed;

const WANTED: &str = "running";
const CREATED: &str = "created";
const NOT_AT_WORK: [&str; 2] = ["paused", "restarting"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Deed {
    Create,
    Recreate,
    Start,
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Apart,
    Again,
}

impl Deed {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Recreate => "recreate",
            Self::Start => "start",
            Self::Keep => "keep",
        }
    }

    pub(crate) fn makes(self) -> bool {
        matches!(self, Self::Create | Self::Recreate)
    }
}

impl Why {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Apart => "apart",
            Self::Again => "again",
        }
    }
}

pub(crate) fn deed_of(
    described: &Described,
    placed: Option<&Placed>,
    present: Option<&Present>,
) -> (Deed, Option<Why>) {
    let present = present.filter(|one| one.engine_id.is_some());
    let Some(present) = present else {
        return (Deed::Create, None);
    };
    let Some(placed) = placed else {
        return (Deed::Recreate, Some(Why::Again));
    };
    if placed.engine_id != present.engine_id {
        let why = if placed.is_in_doubt {
            Why::Again
        } else {
            Why::Apart
        };
        return (Deed::Recreate, Some(why));
    }
    if placed.mark != described.mark {
        return (Deed::Recreate, None);
    }
    if is_startable(present, Some(described.spec.restart)) {
        (Deed::Start, None)
    } else {
        (Deed::Keep, None)
    }
}

pub(crate) fn is_startable(one: &Present, restart: Option<Restart>) -> bool {
    let is_over = is_finished(one) && restart != Some(Restart::Always);
    one.engine_id.is_some() && !one.is_running && !is_over
}

pub(crate) fn is_at_work(one: &Present) -> bool {
    (one.is_running && !NOT_AT_WORK.contains(&one.status.as_str())) || is_finished(one)
}

fn is_finished(one: &Present) -> bool {
    !one.is_running
        && one.exit_code == Some(0)
        && one.want.as_deref() == Some(WANTED)
        && one.status != CREATED
}

#[cfg(test)]
pub(crate) mod tests {
    use keel::prelude::*;
    use keel::sdk::serde_json;
    use keel_containers_rules::names::AdoptedName;

    use super::*;

    pub(crate) fn present(status: &str, code: Option<i32>) -> Present {
        Present {
            id: "1".to_owned(),
            name: "shop-web".to_owned(),
            project: Some("shop".to_owned()),
            service: Some("web".to_owned()),
            engine_id: Some("new".to_owned()),
            number: Some(1),
            is_own: true,
            is_running: ["running", "paused", "restarting"].contains(&status),
            want: Some(WANTED.to_owned()),
            status: status.to_owned(),
            health: None,
            exit_code: code,
            cpu: None,
            memory_used: None,
            ports: Vec::new(),
            is_busy: false,
        }
    }

    fn described(restart: &str) -> Described {
        let spec = json!({
            "name": "shop-web", "image": { "reference": "docker.io/library/nginx:1" },
            "restart": restart,
        });
        Described {
            service: AdoptedName::new("web").expect("a name"),
            spec: serde_json::from_value(spec).expect("a description"),
            variables: Vec::new(),
            mark: "same".to_owned(),
        }
    }

    #[test]
    fn what_is_done_with_a_service_follows_its_mark_and_its_container() {
        let up = present("running", None);
        let ended = |code: i32| present("stopped", Some(code));
        let recorded = Present {
            engine_id: None,
            ..present("stopped", None)
        };
        let again = (Deed::Recreate, Some(Why::Again));
        let apart = (Deed::Recreate, Some(Why::Apart));
        for (restart, placed, present, wanted) in [
            ("always", Some(("same", "new")), None, (Deed::Create, None)),
            ("always", None, Some(recorded), (Deed::Create, None)),
            ("always", None, Some(up.clone()), again),
            ("always", Some(("same", "old")), Some(up.clone()), apart),
            (
                "always",
                Some(("other", "new")),
                Some(up.clone()),
                (Deed::Recreate, None),
            ),
            (
                "always",
                Some(("same", "new")),
                Some(up),
                (Deed::Keep, None),
            ),
            (
                "always",
                Some(("same", "new")),
                Some(ended(0)),
                (Deed::Start, None),
            ),
            (
                "no",
                Some(("same", "new")),
                Some(ended(0)),
                (Deed::Keep, None),
            ),
            (
                "no",
                Some(("same", "new")),
                Some(ended(1)),
                (Deed::Start, None),
            ),
        ] {
            let placed = placed.map(|(mark, id)| Placed {
                mark: mark.to_owned(),
                engine_id: Some(id.to_owned()),
                is_in_doubt: false,
            });
            let deed = deed_of(&described(restart), placed.as_ref(), present.as_ref());
            assert_eq!(deed, wanted, "{restart} {present:?}");
        }
        for (id, wanted) in [("old", again), ("new", (Deed::Keep, None))] {
            let placed = Placed {
                mark: "same".to_owned(),
                engine_id: Some(id.to_owned()),
                is_in_doubt: true,
            };
            let now = present("running", None);
            let deed = deed_of(&described("always"), Some(&placed), Some(&now));
            assert_eq!(deed, wanted, "{id}");
        }
    }
}
