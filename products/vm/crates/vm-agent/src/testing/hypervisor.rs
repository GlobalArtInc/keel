use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use roxmltree::Document;

use super::{Break, held};
use crate::MachineId;
use crate::hypervisor::{
    Confinement, Domain, DomainReason, DomainState, Hypervisor, HypervisorError, HypervisorVersion,
    Sent,
};

type Outcome<T = ()> = Result<T, HypervisorError>;
type Act = Box<dyn FnOnce(&FakeHypervisor) + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HypervisorCall {
    Version,
    Confinement,
    MachineType,
    Domains,
    Domain,
    Description,
    Define,
    Undefine,
    ForbidAutostart,
    Start,
    Shutdown,
    Destroy,
    Reset,
    Reboot,
    Resume,
    ResizeDisk,
    Guest,
}

#[derive(Clone, Default)]
pub struct FakeHypervisor(Arc<Mutex<State>>);

struct State {
    machines: BTreeMap<MachineId, Machine>,
    disconnected: bool,
    failures: Vec<Failure>,
    turns: Vec<Turn>,
    starts: BTreeMap<MachineId, usize>,
    confinement: Option<Confinement>,
    newest_type: String,
    template: Option<PathBuf>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            machines: BTreeMap::new(),
            disconnected: false,
            failures: Vec::new(),
            turns: Vec::new(),
            starts: BTreeMap::new(),
            confinement: Some(Confinement::AppArmor),
            newest_type: "11.1".to_owned(),
            template: None,
        }
    }
}

struct Failure {
    call: HypervisorCall,
    error: HypervisorError,
    side: Break,
}

struct Turn {
    call: HypervisorCall,
    left: usize,
    act: Act,
}

struct Machine {
    domain: Domain,
    defined: Option<String>,
    running: Option<String>,
    disks: BTreeMap<String, u64>,
    guest: BTreeMap<String, String>,
}

impl FakeHypervisor {
    pub fn insert(&self, domain: Domain, macs: &[&str]) {
        let xml = described(&domain, macs);
        let mut machine = Machine::of(domain);
        machine.running = machine.domain.state.active().then(|| xml.clone());
        machine.defined = Some(xml);
        held(&self.0).machines.insert(machine.domain.id, machine);
    }

    pub fn power_off(&self, id: MachineId, reason: DomainReason) {
        let mut state = held(&self.0);
        let machine = state.expected(id);
        assert!(machine.domain.state.active(), "{id:?} is off already");
        state.stop(id, reason);
    }

    pub fn pause(&self, id: MachineId, reason: DomainReason) {
        let mut state = held(&self.0);
        let machine = state.expected(id);
        assert_eq!(machine.domain.state, DomainState::Running, "{id:?}");
        machine.domain.state = DomainState::Paused;
        machine.domain.reason = reason;
    }

    pub fn guest_answers(&self, id: MachineId, command: &str, text: &str) {
        let mut state = held(&self.0);
        let answers = &mut state.expected(id).guest;
        answers.insert(command.to_owned(), text.to_owned());
    }

    pub fn fail_next(&self, call: HypervisorCall, error: HypervisorError, side: Break) {
        held(&self.0).failures.push(Failure { call, error, side });
    }

    pub fn before_call(
        &self,
        call: HypervisorCall,
        nth: usize,
        act: impl FnOnce(&Self) + Send + 'static,
    ) {
        assert!(nth > 0, "the next {call:?} is the first");
        held(&self.0).turns.push(Turn {
            call,
            left: nth,
            act: Box::new(act),
        });
    }

    pub fn confine(&self, confinement: Option<Confinement>) {
        held(&self.0).confinement = confinement;
    }

    pub fn upgrade(&self, newest_type: &str) {
        newest_type.clone_into(&mut held(&self.0).newest_type);
    }

    pub fn take_variables_from(&self, template: &Path) {
        held(&self.0).template = Some(template.to_owned());
    }

    pub fn disconnect(&self) {
        held(&self.0).disconnected = true;
    }

    pub fn reconnect(&self) {
        held(&self.0).disconnected = false;
    }

    pub fn starts(&self, id: MachineId) -> usize {
        held(&self.0).starts.get(&id).copied().unwrap_or_default()
    }

    pub fn disk_bytes(&self, id: MachineId, target: &str) -> Option<u64> {
        held(&self.0).machines.get(&id)?.disks.get(target).copied()
    }

    fn call<T>(
        &self,
        call: HypervisorCall,
        act: impl FnOnce(&mut State) -> Outcome<T>,
    ) -> Outcome<T> {
        let due = held(&self.0).due(call);
        for act in due {
            act(self);
        }
        let mut state = held(&self.0);
        if state.disconnected {
            return Err(HypervisorError::Disconnected {
                sent: Sent::No,
                detail: "the test disconnected it".to_owned(),
            });
        }
        match state.failure(call) {
            Some(Failure { error, side, .. }) => {
                if side == Break::After {
                    drop(act(&mut state));
                }
                Err(error)
            }
            None => act(&mut state),
        }
    }

    fn on<T>(
        &self,
        call: HypervisorCall,
        id: MachineId,
        act: impl FnOnce(&mut Machine) -> Outcome<T>,
    ) -> Outcome<T> {
        self.call(call, |state| act(state.machine(id)?))
    }
}

impl State {
    fn failure(&mut self, call: HypervisorCall) -> Option<Failure> {
        let at = self
            .failures
            .iter()
            .position(|failure| failure.call == call)?;
        Some(self.failures.remove(at))
    }

    fn due(&mut self, call: HypervisorCall) -> Vec<Act> {
        for turn in self.turns.iter_mut().filter(|turn| turn.call == call) {
            turn.left -= 1;
        }
        self.turns
            .extract_if(.., |turn| turn.left == 0)
            .map(|turn| turn.act)
            .collect()
    }

    fn expected(&mut self, id: MachineId) -> &mut Machine {
        match self.machines.get_mut(&id) {
            Some(machine) => machine,
            None => panic!("the fake hypervisor has no {id:?}"),
        }
    }

    fn machine(&mut self, id: MachineId) -> Outcome<&mut Machine> {
        self.machines.get_mut(&id).ok_or(HypervisorError::Missing)
    }

    fn stop(&mut self, id: MachineId, reason: DomainReason) {
        if let Some(machine) = self.machines.get_mut(&id) {
            machine.domain.state = DomainState::Stopped;
            machine.domain.reason = reason;
            machine.running = None;
            if machine.defined.is_none() {
                self.machines.remove(&id);
            }
        }
    }
}

impl Machine {
    fn of(domain: Domain) -> Self {
        Self {
            domain,
            defined: None,
            running: None,
            disks: BTreeMap::new(),
            guest: BTreeMap::new(),
        }
    }

    fn needs(&self, state: DomainState) -> Outcome {
        if self.domain.state == state {
            Ok(())
        } else {
            Err(HypervisorError::WrongState)
        }
    }

    fn needs_power(&self) -> Outcome {
        if self.domain.state.active() {
            Ok(())
        } else {
            Err(HypervisorError::WrongState)
        }
    }

    fn has_disk(&self, target: &str) -> bool {
        self.running
            .as_deref()
            .is_some_and(|xml| disks(xml).iter().any(|disk| disk == target))
    }
}

impl Hypervisor for FakeHypervisor {
    fn version(&self) -> Outcome<HypervisorVersion> {
        self.call(HypervisorCall::Version, |_| {
            Ok(HypervisorVersion {
                libvirt: "12.9.0".to_owned(),
                qemu: "11.1.4".to_owned(),
            })
        })
    }

    fn confinement(&self, _: Duration) -> Outcome<Option<Confinement>> {
        self.call(HypervisorCall::Confinement, |state| Ok(state.confinement))
    }

    fn machine_type(&self, _: &str, board: &str) -> Outcome<String> {
        self.call(HypervisorCall::MachineType, |state| {
            let family = if board == "q35" { "pc-q35" } else { board };
            Ok(format!("{family}-{}", state.newest_type))
        })
    }

    fn domains(&self) -> Outcome<Vec<Domain>> {
        self.call(HypervisorCall::Domains, |state| {
            Ok(state
                .machines
                .values()
                .map(|machine| machine.domain.clone())
                .collect())
        })
    }

    fn domain(&self, id: MachineId) -> Outcome<Domain> {
        self.on(HypervisorCall::Domain, id, |machine| {
            Ok(machine.domain.clone())
        })
    }

    fn description(&self, id: MachineId, live: bool) -> Outcome<String> {
        self.call(HypervisorCall::Description, |state| {
            let template = state.template.clone();
            let machine = state.machine(id)?;
            let running = machine.running.as_ref().filter(|_| live);
            let described = running
                .or(machine.defined.as_ref())
                .or(machine.running.as_ref())
                .ok_or(HypervisorError::Missing)?;
            Ok(completed(described, template.as_deref()))
        })
    }

    fn define(&self, xml: &str) -> Outcome {
        self.call(HypervisorCall::Define, |state| {
            let (id, name) = named(xml).ok_or_else(|| {
                HypervisorError::Refused("the description names no uuid or no name".to_owned())
            })?;
            let taken = state
                .machines
                .values()
                .any(|machine| (machine.domain.id == id) != (machine.domain.name == name));
            if taken {
                return Err(HypervisorError::Refused(format!(
                    "a machine {name} is defined under another uuid, or this uuid under another name"
                )));
            }
            let machine = state.machines.entry(id).or_insert_with(|| {
                Machine::of(Domain {
                    id,
                    name,
                    state: DomainState::Stopped,
                    reason: DomainReason::Unknown,
                    autostart: false,
                })
            });
            machine.defined = Some(xml.to_owned());
            Ok(())
        })
    }

    fn undefine(&self, id: MachineId) -> Outcome {
        self.call(HypervisorCall::Undefine, |state| {
            let machine = state.machine(id)?;
            machine.defined = None;
            machine.domain.autostart = false;
            if !machine.domain.state.active() {
                state.machines.remove(&id);
            }
            Ok(())
        })
    }

    fn forbid_autostart(&self, id: MachineId) -> Outcome {
        self.on(HypervisorCall::ForbidAutostart, id, |machine| {
            machine.domain.autostart = false;
            Ok(())
        })
    }

    fn start(&self, id: MachineId) -> Outcome {
        self.call(HypervisorCall::Start, |state| {
            let machine = state.machine(id)?;
            machine.needs(DomainState::Stopped)?;
            machine.domain.state = DomainState::Running;
            machine.domain.reason = DomainReason::Unknown;
            machine.running = machine.defined.clone();
            *state.starts.entry(id).or_default() += 1;
            Ok(())
        })
    }

    fn shutdown(&self, id: MachineId) -> Outcome {
        self.on(HypervisorCall::Shutdown, id, |machine| {
            machine.needs_power()
        })
    }

    fn destroy(&self, id: MachineId) -> Outcome {
        self.call(HypervisorCall::Destroy, |state| {
            state.machine(id)?.needs_power()?;
            state.stop(id, DomainReason::Host);
            Ok(())
        })
    }

    fn reset(&self, id: MachineId) -> Outcome {
        self.on(HypervisorCall::Reset, id, |machine| {
            machine.needs(DomainState::Running)
        })
    }

    fn reboot(&self, id: MachineId) -> Outcome {
        self.on(HypervisorCall::Reboot, id, |machine| {
            machine.needs(DomainState::Running)
        })
    }

    fn resume(&self, id: MachineId) -> Outcome {
        self.on(HypervisorCall::Resume, id, |machine| {
            machine.needs(DomainState::Paused)?;
            machine.domain.state = DomainState::Running;
            machine.domain.reason = DomainReason::Unknown;
            Ok(())
        })
    }

    fn resize_disk(&self, id: MachineId, target: &str, bytes: u64) -> Outcome {
        self.on(HypervisorCall::ResizeDisk, id, |machine| {
            machine.needs_power()?;
            if !machine.has_disk(target) {
                return Err(HypervisorError::Refused(format!(
                    "the machine has no disk {target}"
                )));
            }
            machine.disks.insert(target.to_owned(), bytes);
            Ok(())
        })
    }

    fn guest(&self, id: MachineId, command: &str, _: Duration) -> Outcome<String> {
        self.on(HypervisorCall::Guest, id, |machine| {
            machine.needs_power()?;
            machine.guest.get(command).cloned().ok_or_else(|| {
                HypervisorError::Refused("the guest agent is not connected".to_owned())
            })
        })
    }
}

fn completed(xml: &str, template: Option<&Path>) -> String {
    let named = template.map_or("<nvram".to_owned(), |template| {
        format!("<nvram template=\"{}\"", template.display())
    });
    xml.replacen("<nvram", &named, 1)
}

fn named(xml: &str) -> Option<(MachineId, String)> {
    let document = Document::parse(xml).ok()?;
    let text = |name: &str| {
        document
            .root_element()
            .children()
            .find(|child| child.has_tag_name(name))
            .and_then(|child| child.text())
    };
    let id = MachineId::from_uuid(text("uuid")?.trim())?;
    Some((id, text("name")?.to_owned()))
}

fn disks(xml: &str) -> Vec<String> {
    let Ok(document) = Document::parse(xml) else {
        return Vec::new();
    };
    document
        .descendants()
        .filter(|node| node.has_tag_name("target"))
        .filter(|node| node.parent().is_some_and(|disk| disk.has_tag_name("disk")))
        .filter_map(|node| node.attribute("dev").map(str::to_owned))
        .collect()
}

fn described(domain: &Domain, macs: &[&str]) -> String {
    let interfaces: String = macs
        .iter()
        .map(|mac| {
            format!(
                "<interface type=\"bridge\"><mac address=\"{}\"/></interface>",
                escaped(mac)
            )
        })
        .collect();
    format!(
        "<domain><name>{}</name><uuid>{}</uuid><devices><disk type=\"file\"><target dev=\"vda\"/></disk>{interfaces}</devices></domain>",
        escaped(&domain.name),
        domain.id.uuid()
    )
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = "<domain><name>a</name><uuid>f47ac10b-58cc-4372-a567-0e02b2c3d479</uuid><devices><disk><target dev=\"vda\"/></disk></devices></domain>";

    fn machine() -> MachineId {
        MachineId::from_uuid("f47ac10b-58cc-4372-a567-0e02b2c3d479").unwrap()
    }

    fn running() -> FakeHypervisor {
        let hypervisor = FakeHypervisor::default();
        hypervisor.define(XML).unwrap();
        hypervisor.start(machine()).unwrap();
        hypervisor
    }

    #[test]
    fn a_defined_machine_starts_once_and_is_refused_what_its_state_does_not_allow() {
        let hypervisor = FakeHypervisor::default();
        let id = machine();
        assert_eq!(hypervisor.start(id), Err(HypervisorError::Missing));
        hypervisor.define(XML).unwrap();
        for refused in [
            hypervisor.shutdown(id),
            hypervisor.destroy(id),
            hypervisor.reset(id),
            hypervisor.reboot(id),
            hypervisor.resume(id),
            hypervisor.resize_disk(id, "vda", 1),
        ] {
            assert_eq!(refused, Err(HypervisorError::WrongState));
        }
        hypervisor.start(id).unwrap();
        assert_eq!(hypervisor.start(id), Err(HypervisorError::WrongState));
        assert_eq!(hypervisor.starts(id), 1);
        let state = |state, reason| {
            let domain = hypervisor.domain(id).unwrap();
            assert_eq!((domain.state, domain.reason), (state, reason));
        };
        hypervisor.shutdown(id).unwrap();
        state(DomainState::Running, DomainReason::Unknown);
        hypervisor.pause(id, DomainReason::NoSpace);
        state(DomainState::Paused, DomainReason::NoSpace);
        hypervisor.resume(id).unwrap();
        hypervisor.power_off(id, DomainReason::Guest);
        state(DomainState::Stopped, DomainReason::Guest);
    }

    #[test]
    fn a_crashed_machine_and_one_of_an_unknown_state_are_destroyed_and_not_started() {
        for state in [DomainState::Crashed, DomainState::Unknown] {
            let hypervisor = FakeHypervisor::default();
            let domain = Domain {
                id: machine(),
                name: "a".to_owned(),
                state,
                reason: DomainReason::Unknown,
                autostart: false,
            };
            hypervisor.insert(domain, &[]);
            let started = hypervisor.start(machine());
            assert_eq!(started, Err(HypervisorError::WrongState), "{state:?}");
            hypervisor.destroy(machine()).unwrap();
            hypervisor.start(machine()).unwrap();
        }
    }

    #[test]
    fn a_planned_failure_meets_one_call_before_it_is_carried_out_or_after() {
        let hypervisor = FakeHypervisor::default();
        let id = machine();
        hypervisor.define(XML).unwrap();
        let refused = HypervisorError::Refused("no such processor".to_owned());
        let lost = HypervisorError::Timeout(Sent::Unknown);
        hypervisor.fail_next(HypervisorCall::Start, refused.clone(), Break::Before);
        hypervisor.fail_next(HypervisorCall::Start, lost.clone(), Break::After);
        assert_eq!(hypervisor.start(id), Err(refused));
        assert_eq!(hypervisor.starts(id), 0);
        assert_eq!(hypervisor.start(id), Err(lost));
        assert_eq!(hypervisor.starts(id), 1);
        assert_eq!(hypervisor.start(id), Err(HypervisorError::WrongState));
    }

    #[test]
    fn a_disk_of_the_machine_takes_any_size_and_another_one_is_refused() {
        let hypervisor = running();
        let id = machine();
        for bytes in [2048, 1024] {
            hypervisor.resize_disk(id, "vda", bytes).unwrap();
            assert_eq!(hypervisor.disk_bytes(id, "vda"), Some(bytes));
        }
        let refused = hypervisor.resize_disk(id, "vdb", 1024);
        assert!(matches!(refused, Err(HypervisorError::Refused(_))));
        assert_eq!(hypervisor.disk_bytes(id, "vdb"), None);
    }

    #[test]
    fn a_guest_says_what_the_test_told_it_and_is_silent_about_the_rest() {
        let hypervisor = running();
        hypervisor.guest_answers(machine(), "guest-get-host-name", "{}");
        let ask = |command| hypervisor.guest(machine(), command, Duration::ZERO);
        assert_eq!(ask("guest-get-host-name").as_deref(), Ok("{}"));
        assert!(matches!(
            ask("guest-get-osinfo"),
            Err(HypervisorError::Refused(_))
        ));
    }

    #[test]
    fn a_new_description_waits_for_the_next_start_and_a_running_machine_outlives_its_own() {
        let hypervisor = running();
        let id = machine();
        let grown = XML.replace("<devices>", "<vcpu>2</vcpu><devices>");
        hypervisor.define(&grown).unwrap();
        assert_eq!(hypervisor.description(id, true).unwrap(), XML);
        assert_eq!(hypervisor.description(id, false).unwrap(), grown);
        hypervisor.undefine(id).unwrap();
        assert!(hypervisor.domain(id).is_ok());
        hypervisor.destroy(id).unwrap();
        assert_eq!(hypervisor.domain(id), Err(HypervisorError::Missing));
    }
}
