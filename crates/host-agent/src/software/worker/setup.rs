use std::time::Duration;

use super::Run;
use crate::process;
use crate::protocol::{ERROR_EXEC_FAILED, Failure};
use crate::software::catalogue::Program;
use crate::software::{keel, recipe};

const CHECK_LIMIT: Duration = Duration::from_secs(60);
const SETUP_LIMIT: Duration = Duration::from_secs(5 * 60);

impl Run<'_> {
    pub(super) fn check_setup(
        &mut self,
        program: &'static Program,
    ) -> Result<Vec<&'static str>, Failure> {
        self.asked_setup()?.packages(program)
    }

    pub(super) fn close_storage(&mut self) -> Result<(), Failure> {
        self.keel(&recipe::CLOSE_STORAGE)
    }

    pub(super) fn run_setup(&mut self) -> Result<(), Failure> {
        self.keel(&recipe::SETUP)
    }

    pub(super) fn prove_setup(&mut self) -> Result<(), Failure> {
        let left = self.asked_setup()?.changes;
        if left.is_empty() {
            return Ok(());
        }
        Err(Failure::new(
            ERROR_EXEC_FAILED,
            format!(
                "keel {} ended well, but this is still to be done: {}",
                recipe::SETUP.join(" "),
                left.join("; ")
            ),
        ))
    }

    fn keel(&mut self, argv: &[&str]) -> Result<(), Failure> {
        let keel = keel(self.policy)?;
        let output = self.attempt(&keel, argv, SETUP_LIMIT)?;
        process::checked(&keel, output).map(drop)
    }

    fn asked_setup(&mut self) -> Result<recipe::Checked, Failure> {
        let checked = recipe::check(self.policy, CHECK_LIMIT)?;
        self.log.say(&checked.notes);
        match checked.refused() {
            Some(refused) => Err(refused),
            None => Ok(checked),
        }
    }
}
