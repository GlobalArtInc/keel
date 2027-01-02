use std::collections::BTreeSet;
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;

use crate::checks::residents;
use crate::errors::TIMEOUT;
use crate::hypervisor::{Domain, DomainState, Hypervisor, HypervisorError};
use crate::policy::NodePolicy;
use crate::{MachineId, Parts};

const FOR_SYSTEMD: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug)]
pub struct Patience {
    pub guests: Duration,
    pub libvirt: Duration,
    pub pause: Duration,
}

impl Patience {
    pub const OF_A_SERVER: Self = Self {
        guests: Duration::from_secs(180),
        libvirt: Duration::from_secs(10),
        pause: Duration::from_secs(1),
    };
}

pub fn shut_down(
    parts: &Parts,
    policy: &NodePolicy,
    patience: Patience,
    say: &mut dyn FnMut(&str),
) -> Result<(), AgentOpError> {
    if !parts.facts.stopping(FOR_SYSTEMD) {
        say("this server is not going down, so its machines run on");
        return Ok(());
    }
    let begun = Instant::now();
    let hypervisor = (parts.hypervisor)(policy);
    let mut asked = BTreeSet::new();
    let mut left = Vec::new();
    loop {
        let limit = match residents(parts, policy) {
            Ok(found) => {
                left = found.own.into_iter().filter(ends_when_asked).collect();
                if left.is_empty() {
                    say("no machine runs any more");
                    return Ok(());
                }
                for domain in &left {
                    if begun.elapsed() < patience.guests && !asked.contains(&domain.id) {
                        ask(hypervisor.as_ref(), domain, &mut asked, say);
                    }
                }
                patience.guests
            }
            Err(error) => {
                say(&format!("which machines run is not known: {error}"));
                match left.is_empty() {
                    true if begun.elapsed() >= patience.libvirt => return Err(error),
                    true => patience.libvirt,
                    false => patience.guests,
                }
            }
        };
        if begun.elapsed() >= limit && !left.is_empty() {
            return Err(still_running(&left, limit));
        }
        thread::sleep(patience.pause);
    }
}

fn ends_when_asked(domain: &Domain) -> bool {
    matches!(
        domain.state,
        DomainState::Running | DomainState::ShuttingDown
    )
}

fn ask(
    hypervisor: &dyn Hypervisor,
    domain: &Domain,
    asked: &mut BTreeSet<MachineId>,
    say: &mut dyn FnMut(&str),
) {
    match hypervisor.shutdown(domain.id) {
        Ok(()) => {
            say(&format!("{} is asked to shut down", domain.name));
            asked.insert(domain.id);
        }
        Err(HypervisorError::Missing | HypervisorError::WrongState) => {}
        Err(error) => say(&format!("{} is not asked yet: {error}", domain.name)),
    }
}

fn still_running(left: &[Domain], limit: Duration) -> AgentOpError {
    let names: Vec<&str> = left.iter().map(|domain| domain.name.as_str()).collect();
    AgentOpError::new(
        TIMEOUT,
        format!(
            "{} s are over, and these machines lose their power with the server: {}",
            limit.as_secs(),
            names.join(", ")
        ),
    )
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::sync::Arc;

    use keel::sdk::serde_json;

    use super::*;
    use crate::hypervisor::{DomainReason, Sent};
    use crate::records::{Machines, Wanted};
    use crate::scope::{Site, spec};
    use crate::testing::{Break, FakeFacts, FakeHypervisor, HypervisorCall};

    const WEB: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
    const MAIL: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA2";
    const STRANGER: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA3";
    const SHORT: Patience = Patience {
        guests: Duration::from_millis(50),
        libvirt: Duration::ZERO,
        pause: Duration::from_millis(1),
    };
    const LONG: Patience = Patience {
        guests: Duration::from_secs(60),
        libvirt: Duration::from_secs(60),
        pause: Duration::from_millis(1),
    };

    struct Server {
        site: Site,
        facts: FakeFacts,
        hypervisor: FakeHypervisor,
    }

    fn id(machine: &str) -> MachineId {
        MachineId::from(machine.parse::<Id>().unwrap())
    }

    impl Server {
        fn going_down() -> Self {
            let server = Self {
                site: Site::new(),
                facts: FakeFacts::default(),
                hypervisor: FakeHypervisor::default(),
            };
            server.facts.change(|facts| facts.stopping = true);
            server
        }

        fn stranger(&self, machine: &str, name: &str, state: DomainState) {
            let domain = Domain {
                id: id(machine),
                name: name.to_owned(),
                state,
                reason: DomainReason::Unknown,
                autostart: false,
            };
            self.hypervisor.insert(domain, &[]);
        }

        fn machine(&self, machine: &str, name: &str, state: DomainState) {
            self.stranger(machine, name, state);
            let spec = serde_json::from_value(spec()).unwrap();
            let wanted = Wanted {
                epoch: 1,
                spec_rev: 1,
                spec: &spec,
                boot_id: None,
            };
            let id = id(machine);
            Machines::of(&self.site.policy())
                .put(id, wanted, || Ok(id.id()), |_| Ok(()))
                .unwrap();
        }

        fn goes_off_at(&self, look: usize, machine: &str) {
            let id = id(machine);
            self.hypervisor
                .before_call(HypervisorCall::Domains, look, move |hypervisor| {
                    hypervisor.power_off(id, DomainReason::Guest);
                });
        }

        fn state(&self, machine: &str) -> DomainState {
            self.hypervisor.domain(id(machine)).unwrap().state
        }

        fn shut_down(&self, patience: Patience) -> (Result<(), AgentOpError>, Vec<String>) {
            let hypervisor = self.hypervisor.clone();
            let parts = Parts::new(
                Arc::new(move |_| Box::new(hypervisor.clone())),
                Arc::new(self.facts.clone()),
            );
            let mut said = Vec::new();
            let mut say = |line: &str| said.push(line.to_owned());
            let ended = shut_down(&parts, &self.site.policy(), patience, &mut say);
            (ended, said)
        }
    }

    #[test]
    fn a_server_that_stays_up_asks_nobody() {
        let server = Server::going_down();
        server.facts.change(|facts| facts.stopping = false);
        server.machine(WEB, "web", DomainState::Running);
        let (ended, said) = server.shut_down(SHORT);
        ended.unwrap();
        assert_eq!(
            said,
            ["this server is not going down, so its machines run on"]
        );
    }

    #[test]
    fn the_guests_of_the_own_machines_are_asked_once_and_waited_for_and_nobody_else_is() {
        let server = Server::going_down();
        server.machine(WEB, "web", DomainState::Running);
        server.machine(MAIL, "mail", DomainState::Running);
        server.stranger(STRANGER, "somebody", DomainState::Running);
        server.goes_off_at(3, WEB);
        server.goes_off_at(5, MAIL);
        let (ended, said) = server.shut_down(LONG);
        ended.unwrap();
        let expected = [
            "web is asked to shut down",
            "mail is asked to shut down",
            "no machine runs any more",
        ];
        assert_eq!(said, expected);
        assert_eq!(server.state(STRANGER), DomainState::Running);
    }

    #[test]
    fn a_machine_that_is_off_or_cannot_answer_holds_nobody_up() {
        let server = Server::going_down();
        server.machine(WEB, "web", DomainState::Stopped);
        server.machine(MAIL, "mail", DomainState::Paused);
        let (ended, said) = server.shut_down(LONG);
        ended.unwrap();
        assert_eq!(said, ["no machine runs any more"]);
    }

    #[test]
    fn a_guest_that_does_not_end_is_named_when_the_time_is_over_and_left_as_it_is() {
        let server = Server::going_down();
        server.machine(WEB, "web", DomainState::Running);
        let (ended, _) = server.shut_down(SHORT);
        let error = ended.unwrap_err();
        assert_eq!(error.key(), TIMEOUT);
        assert!(error.detail().ends_with(": web"), "{}", error.detail());
        assert_eq!(server.state(WEB), DomainState::Running);
    }

    #[test]
    fn a_question_that_failed_is_asked_again() {
        let server = Server::going_down();
        server.machine(WEB, "web", DomainState::Running);
        for call in [HypervisorCall::Shutdown, HypervisorCall::Domains] {
            let silent = HypervisorError::Timeout(Sent::No);
            server.hypervisor.fail_next(call, silent, Break::Before);
        }
        server.goes_off_at(5, WEB);
        let (ended, said) = server.shut_down(LONG);
        ended.unwrap();
        let told = said.iter().map(|line| line.split(':').next().unwrap());
        let expected = [
            "which machines run is not known",
            "web is not asked yet",
            "web is asked to shut down",
            "no machine runs any more",
        ];
        assert_eq!(told.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_libvirt_that_never_answers_holds_the_server_up_for_a_moment_only() {
        let server = Server::going_down();
        server.hypervisor.disconnect();
        let patience = Patience {
            libvirt: Duration::from_millis(20),
            ..LONG
        };
        let (ended, said) = server.shut_down(patience);
        ended.unwrap_err();
        assert!(said.len() > 1, "{said:?}");
    }
}
