use std::time::Duration;

use keel::prelude::*;
use keel_containers_agent::{Paths, Programs, is_active, reasons_to_hold};
use keel_containers_rules::policy::{EngineChoice, Policy};

use crate::ops::{BAD_POLICY, CLASS};
use crate::poll::PRODUCT;

const WITHIN: Duration = Duration::from_secs(7);
const BAD_SECTION: &str =
    "the section of containers in agent.yaml is not valid; keel containers setup --check says why";

pub(crate) fn hold() -> AgentHold {
    AgentHold::new(PRODUCT, |scope| {
        let policy = Policy::parse(scope.policy())
            .map_err(|_| AgentOpError::new(BAD_POLICY, BAD_SECTION))?;
        Ok(kept(Some(policy.engine())))
    })
    .policy(CLASS)
    .without_section(|| Ok(kept(None)))
}

fn kept(engine: Option<EngineChoice>) -> Vec<String> {
    let programs = Programs::default();
    let is_on = move |kind| is_active(&programs, kind);
    reasons_to_hold(&Paths::default(), engine, is_on, WITHIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hold_of_containers_answers_without_a_section_too() {
        let hold = hold();
        assert_eq!((hold.product(), hold.class()), ("containers", "containers"));
        assert!(hold.held_without_section().is_some());
    }
}
