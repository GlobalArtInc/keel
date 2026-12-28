use std::time::Duration;

use super::Run;
use crate::process;
use crate::protocol::{ERROR_EXEC_FAILED, Failure};
use crate::software::catalogue::{Program, Recipe};
use crate::software::keel;
use crate::software::recipe::{Checked, check};

const CHECK_LIMIT: Duration = Duration::from_secs(60);
const SETUP_LIMIT: Duration = Duration::from_secs(5 * 60);

impl Run<'_> {
    pub(super) fn check_setup(
        &mut self,
        program: &'static Program,
        recipe: Recipe,
    ) -> Result<Vec<&'static str>, Failure> {
        self.asked_setup(recipe)?.packages(program)
    }

    pub(super) fn before_packages(
        &mut self,
        recipe: Recipe,
        packages: &[&'static str],
    ) -> Result<(), Failure> {
        match recipe.before(packages) {
            Some(argv) => self.keel(argv),
            None => Ok(()),
        }
    }

    pub(super) fn run_setup(&mut self, recipe: Recipe) -> Result<(), Failure> {
        self.keel(recipe.setup())
    }

    pub(super) fn prove_setup(&mut self, recipe: Recipe) -> Result<(), Failure> {
        let left = self.asked_setup(recipe)?.changes;
        if left.is_empty() {
            return Ok(());
        }
        Err(Failure::new(
            ERROR_EXEC_FAILED,
            format!(
                "keel {} ended well, but this is still to be done: {}",
                recipe.setup().join(" "),
                left.join("; ")
            ),
        ))
    }

    fn keel(&mut self, argv: &[&str]) -> Result<(), Failure> {
        let keel = keel(self.policy)?;
        let output = self.attempt(&keel, argv, SETUP_LIMIT)?;
        process::checked(&keel, output).map(drop)
    }

    fn asked_setup(&mut self, recipe: Recipe) -> Result<Checked, Failure> {
        let checked = check(self.policy, recipe, CHECK_LIMIT)?;
        self.log.say(&checked.notes);
        match checked.refused() {
            Some(refused) => Err(refused),
            None => Ok(checked),
        }
    }
}
