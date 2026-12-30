use keel_containers_engine::Kind;

use crate::server::Server;

const PROFILE: &str = include_str!("containers-default.profile");

#[derive(Debug, Default)]
pub(crate) struct Signals {
    revision: Option<u64>,
    said: Option<String>,
}

impl Signals {
    pub(crate) fn keep(&mut self, server: &Server) {
        let failure = self.load(server).err();
        if self.is_news(failure)
            && let Some(error) = &self.said
        {
            tracing::error!(
                %error,
                "the AppArmor profile of the containers is not loaded, so the processes of one container may not signal each other: some images never start and some containers end only by SIGKILL"
            );
        }
    }

    fn load(&mut self, server: &Server) -> Result<(), String> {
        if !matches!(server.wanted(), Ok(Kind::Podman)) {
            return Ok(());
        }
        let Some(found) = server.system.policy_revision()? else {
            return Ok(());
        };
        if self.revision == Some(found) {
            return Ok(());
        }
        self.revision = None;
        server.system.load_profile(PROFILE)?;
        let left = server.system.policy_revision()?;
        self.revision = left.filter(|left| left.saturating_sub(found) <= 1);
        tracing::info!(
            "the AppArmor profile of the containers is loaded, their processes can signal each other"
        );
        Ok(())
    }

    fn is_news(&mut self, failure: Option<String>) -> bool {
        let is_news = failure.is_some() && failure != self.said;
        self.said = failure;
        is_news
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_told_once_until_it_changes_or_passes() {
        let mut signals = Signals::default();
        let mut tell = |failure: Option<&str>| signals.is_news(failure.map(str::to_owned));
        let told = [
            Some("one"),
            Some("one"),
            Some("two"),
            None,
            None,
            Some("two"),
        ]
        .map(&mut tell);
        assert_eq!(told, [true, false, true, false, false, true]);
    }

    #[test]
    fn both_rules_for_a_stacked_label_name_the_profile_itself() {
        let head = PROFILE.lines().find_map(|line| {
            let line = line.strip_prefix("profile ")?;
            line.split_once(" flags=")
        });
        let (name, _) = head.unwrap();
        for rule in ["signal (send,receive)", "ptrace (trace,read)"] {
            for peer in [name.to_owned(), format!("{name}//&*")] {
                let rule = format!("  {rule} peer={peer},");
                assert_eq!(PROFILE.lines().filter(|line| *line == rule).count(), 1);
            }
        }
        assert_eq!(PROFILE.matches("//&").count(), 2);
    }
}
