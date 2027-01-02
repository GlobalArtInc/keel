use keel::prelude::*;
use keel::sdk::system::Texts;
use keel_host::api::{HostPrograms, component_programs};

use crate::verdict::Verdict;
use crate::watch::Watch;
use crate::{PRODUCT, PROGRAM};

pub(crate) const COMPONENT: &str = "hosting.access";
const TITLE: &str = "OpenSSH";
const CHANGED: &str = "hosting.access.component.changed";
const UNKNOWN: &str = "hosting.access.component.unknown";
const UNCHECKED: &str = "hosting.access.component.unchecked";

pub(crate) fn definition(watch: Arc<Watch>) -> ComponentDef {
    ComponentDef::new(COMPONENT, "hosting.access.component.title")
        .icon("key")
        .order(90)
        .covers(["hosting_access"])
        .pause("hosting.access.component.keeps")
        .warns("hosting.access.component.warns")
        .programs(Checked {
            listed: component_programs(PRODUCT, [PROGRAM]),
            watch,
        })
        .installs(&[PROGRAM])
}

struct Checked {
    listed: HostPrograms,
    watch: Arc<Watch>,
}

#[async_trait]
impl ComponentPrograms for Checked {
    fn ids(&self) -> Vec<String> {
        self.listed.ids()
    }

    async fn list(&self, call: &Call<()>) -> Result<Vec<ProgramNow>> {
        let mut listed = self.listed.list(call).await?;
        for now in &mut listed {
            TITLE.clone_into(&mut now.title);
            let Some((state, key, params)) = shown(now.state, self.watch.verdict()) else {
                continue;
            };
            let texts = call.require::<dyn Texts>()?;
            let text = texts.text(&call.principal().lang, key, &params);
            now.state = state;
            now.note = Some(text.unwrap_or_else(|| key.to_owned()));
        }
        Ok(listed)
    }
}

fn shown(
    listed: ProgramState,
    verdict: Option<Verdict>,
) -> Option<(ProgramState, &'static str, Value)> {
    match listed {
        ProgramState::Absent | ProgramState::Partial | ProgramState::Unknown => return None,
        ProgramState::Running | ProgramState::Stopped | ProgramState::Installed => {}
    }
    match verdict {
        Some(Verdict::Kept) => None,
        Some(Verdict::Broken(reason)) => {
            Some((ProgramState::Partial, CHANGED, json!({ "reason": reason })))
        }
        Some(Verdict::Unknown(reason)) => {
            Some((ProgramState::Unknown, UNKNOWN, json!({ "reason": reason })))
        }
        Some(Verdict::Unprepared) | None => Some((ProgramState::Unknown, UNCHECKED, Value::Null)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rules_that_were_checked_and_found_whole_are_shown_as_the_list_has_them() {
        let broken = || Some(Verdict::Broken("a line".to_owned()));
        let unknown = || Some(Verdict::Unknown("no answer".to_owned()));
        for (listed, verdict, expected) in [
            (ProgramState::Running, Some(Verdict::Kept), None),
            (
                ProgramState::Running,
                broken(),
                Some((ProgramState::Partial, CHANGED)),
            ),
            (
                ProgramState::Installed,
                unknown(),
                Some((ProgramState::Unknown, UNKNOWN)),
            ),
            (
                ProgramState::Running,
                None,
                Some((ProgramState::Unknown, UNCHECKED)),
            ),
            (
                ProgramState::Running,
                Some(Verdict::Unprepared),
                Some((ProgramState::Unknown, UNCHECKED)),
            ),
            (ProgramState::Absent, Some(Verdict::Kept), None),
            (ProgramState::Partial, Some(Verdict::Kept), None),
            (ProgramState::Unknown, Some(Verdict::Kept), None),
        ] {
            let told = shown(listed, verdict.clone()).map(|(state, key, _)| (state, key));
            assert_eq!(told, expected, "{listed:?} {verdict:?}");
        }
    }
}
