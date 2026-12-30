use std::sync::Arc;
use std::time::Duration;

use keel::prelude::*;

use super::CLASS;
use super::host::keeps_vlans_apart;
use super::machine::MachineArgs;
use crate::bridges::LinuxBridges;
use crate::errors::{ADDRESS_BUSY, EXISTS, IO, UNAVAILABLE};
use crate::facts::Facts;
use crate::firewall::{MachineRules, Others};
use crate::hypervisor::{Hypervisor, HypervisorError};
use crate::ledger::Ledger;
use crate::names::{NET_APPLY, NET_CHECK, NET_DROP};
use crate::neighbours::{Answer, Question};
use crate::nft::Nft;
use crate::packets::PacketSockets;
use crate::policy::NodePolicy;
use crate::records::Machines;
use crate::{MachineId, Parts};

const CHANGED: Duration = Duration::from_secs(50);
const ASKED: Duration = Duration::from_secs(10);

pub trait Firewall: Send + Sync {
    fn apply(&self, rules: &MachineRules, others: &Others<'_>) -> Result<(), AgentOpError>;

    fn remove(&self, machine: MachineId) -> Result<(), AgentOpError>;

    fn applied(&self, rules: &MachineRules) -> Result<bool, AgentOpError>;
}

pub trait Neighbours: Send + Sync {
    fn ask(&self, questions: &[Question]) -> Result<Vec<Answer>, AgentOpError>;
}

pub trait Bridges: Send + Sync {
    fn close(&self, bridge: &str) -> Result<(), AgentOpError>;
}

#[derive(Clone)]
pub struct Ports {
    pub bridges: Arc<dyn Bridges>,
    pub firewall: Arc<dyn Firewall>,
    pub neighbours: Arc<dyn Neighbours>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct NetCheckArgs {
    pub machine: Id,
    pub epoch: i64,
}

struct NoNetwork;

impl Ports {
    pub fn of_host() -> Self {
        Self {
            bridges: Arc::new(LinuxBridges::new("/")),
            firewall: Arc::new(Nft::default()),
            neighbours: Arc::new(PacketSockets),
        }
    }
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            bridges: Arc::new(NoNetwork),
            firewall: Arc::new(NoNetwork),
            neighbours: Arc::new(NoNetwork),
        }
    }
}

fn no_network<T>() -> Result<T, AgentOpError> {
    Err(AgentOpError::new(
        UNAVAILABLE,
        "the network of the node is not connected to the agent",
    ))
}

impl Bridges for NoNetwork {
    fn close(&self, _: &str) -> Result<(), AgentOpError> {
        no_network()
    }
}

impl Firewall for NoNetwork {
    fn apply(&self, _: &MachineRules, _: &Others<'_>) -> Result<(), AgentOpError> {
        no_network()
    }

    fn remove(&self, _: MachineId) -> Result<(), AgentOpError> {
        no_network()
    }

    fn applied(&self, _: &MachineRules) -> Result<bool, AgentOpError> {
        no_network()
    }
}

impl Neighbours for NoNetwork {
    fn ask(&self, _: &[Question]) -> Result<Vec<Answer>, AgentOpError> {
        no_network()
    }
}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let [applying, dropping, checking] = [parts.clone(), parts.clone(), parts.clone()];
    let machine = |args: &MachineArgs| args.machine.to_string();
    vec![
        AgentOp::on_object::<MachineArgs, ()>(NET_APPLY, machine, move |scope, args| {
            apply(&applying, scope, &args)
        })
        .answers_within(CHANGED),
        AgentOp::on_object::<MachineArgs, ()>(NET_DROP, machine, move |scope, args| {
            withdraw(&dropping, scope, &args)
        })
        .answers_within(CHANGED),
        AgentOp::on_object::<NetCheckArgs, ()>(
            NET_CHECK,
            |args| args.machine.to_string(),
            move |scope, args| check(&checking, scope, &args),
        )
        .answers_within(ASKED),
    ]
    .into_iter()
    .map(|op| op.policy(CLASS))
    .collect()
}

fn apply(parts: &Parts, scope: &dyn AgentScope, args: &MachineArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let rules = rules(&policy, args.machine, args.epoch)?;
    let others = || others(&policy, rules.machine());
    guarded(parts, &rules, |firewall| {
        Ledger::of(&policy, &parts.at_work).once(args.operation, NET_APPLY, args, || {
            firewall.apply(&rules, &others)
        })?;
        if firewall.applied(&rules)? {
            Ok(())
        } else {
            put_up(firewall, &rules, &others)
        }
    })
}

pub(super) fn standing(parts: &Parts, rules: &MachineRules) -> Result<(), AgentOpError> {
    guarded(parts, rules, |firewall| {
        if firewall.applied(rules)? {
            Ok(())
        } else {
            Err(AgentOpError::new(
                UNAVAILABLE,
                "the rules of the network do not stand for the machine, and vm.net.apply puts them up before it starts",
            ))
        }
    })
}

fn guarded(
    parts: &Parts,
    rules: &MachineRules,
    stand: impl FnOnce(&dyn Firewall) -> Result<(), AgentOpError>,
) -> Result<(), AgentOpError> {
    let closed = close(parts.net.bridges.as_ref(), rules);
    stand(parts.net.firewall.as_ref())?;
    carried(parts.facts.as_ref(), rules)?;
    closed
}

fn close(bridges: &dyn Bridges, rules: &MachineRules) -> Result<(), AgentOpError> {
    let of_the_machine = rules.bridges().into_iter();
    let closed: Vec<_> = of_the_machine.map(|bridge| bridges.close(bridge)).collect();
    closed.into_iter().collect()
}

fn others(policy: &NodePolicy, machine: MachineId) -> Result<Vec<MachineRules>, AgentOpError> {
    let machines = Machines::of(policy);
    let rules = |id| match machines.known(id)? {
        Some(record) => MachineRules::of(&record, policy).map(Some),
        None => Ok(None),
    };
    let ids = machines.ids()?.into_iter().filter(|id| *id != machine);
    let others = ids.filter_map(|id| {
        rules(id).unwrap_or_else(|error| {
            tracing::error!(machine = %id.id(), %error, "the rules of a machine cannot be put up again, so its interfaces pass nothing");
            None
        })
    });
    Ok(others.collect())
}

fn put_up(
    firewall: &dyn Firewall,
    rules: &MachineRules,
    others: &Others<'_>,
) -> Result<(), AgentOpError> {
    firewall.apply(rules, others)?;
    if firewall.applied(rules)? {
        Ok(())
    } else {
        Err(AgentOpError::new(
            IO,
            "the rules of the machine are not those the node was given, something else changes them",
        ))
    }
}

fn withdraw(parts: &Parts, scope: &dyn AgentScope, args: &MachineArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, NET_DROP, args, || {
        let id = MachineId::from(args.machine);
        Machines::of(&policy).leaving(id, args.epoch)?;
        powered_off((parts.hypervisor)(&policy).as_ref(), id)?;
        parts.net.firewall.remove(id)
    })
}

fn check(parts: &Parts, scope: &dyn AgentScope, args: &NetCheckArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let rules = rules(&policy, args.machine, args.epoch)?;
    carried(parts.facts.as_ref(), &rules)?;
    if rules
        .interfaces()
        .iter()
        .all(|card| card.addresses().is_empty())
    {
        return Ok(());
    }
    let as_itself = is_off((parts.hypervisor)(&policy).as_ref(), rules.machine());
    let questions = rules.interfaces().iter().flat_map(|card| {
        card.addresses().iter().map(move |address| Question {
            bridge: card.bridge().to_owned(),
            vlan: card.vlan(),
            from: as_itself.then_some(card.mac()),
            address: *address,
        })
    });
    let answers = parts.net.neighbours.ask(&questions.collect::<Vec<_>>())?;
    let own = |mac| rules.interfaces().iter().any(|card| card.mac() == mac);
    match answers.into_iter().find(|answer| !own(answer.mac)) {
        None => Ok(()),
        Some(Answer { address, mac }) => {
            tracing::warn!(machine = %args.machine, %address, %mac, "the address of a machine is in use");
            Err(AgentOpError::new(ADDRESS_BUSY, address.to_string()))
        }
    }
}

fn rules(policy: &NodePolicy, machine: Id, epoch: i64) -> Result<MachineRules, AgentOpError> {
    let record = Machines::of(policy).current(MachineId::from(machine), epoch)?;
    MachineRules::of(&record, policy)
}

fn carried(facts: &dyn Facts, rules: &MachineRules) -> Result<(), AgentOpError> {
    for interface in rules.interfaces() {
        offered(facts, interface.bridge(), interface.vlan())?;
    }
    Ok(())
}

fn offered(facts: &dyn Facts, bridge: &str, vlan: Option<u16>) -> Result<(), AgentOpError> {
    let found = facts.bridge(bridge);
    if !found.present {
        return Err(AgentOpError::new(
            UNAVAILABLE,
            format!("the node has no bridge {bridge}"),
        ));
    }
    if vlan.is_none() {
        return Ok(());
    }
    if !found.vlan_filtering {
        return Err(AgentOpError::new(
            UNAVAILABLE,
            format!(
                "the bridge {bridge} does not filter VLANs, so every machine on it would share one network: ip link set {bridge} type bridge vlan_filtering 1"
            ),
        ));
    }
    let first = match found.default_vlan {
        Some(vlan) if keeps_vlans_apart(vlan) => return Ok(()),
        Some(vlan) => format!("the VLAN {vlan}"),
        None => "a VLAN the node does not tell".to_owned(),
    };
    Err(AgentOpError::new(
        UNAVAILABLE,
        format!(
            "every port of the bridge {bridge} begins in {first}, and a machine with a VLAN of its own would stay in that one too: ip link set {bridge} type bridge vlan_default_pvid 1"
        ),
    ))
}

fn powered_off(hypervisor: &dyn Hypervisor, id: MachineId) -> Result<(), AgentOpError> {
    match hypervisor.domain(id) {
        Ok(domain) if domain.state.active() => Err(AgentOpError::new(
            EXISTS,
            "the machine is not powered off, and only such a machine loses its rules",
        )),
        Ok(_) | Err(HypervisorError::Missing) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn is_off(hypervisor: &dyn Hypervisor, id: MachineId) -> bool {
    match hypervisor.domain(id) {
        Ok(domain) => !domain.state.active(),
        Err(error) => matches!(error, HypervisorError::Missing),
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::hypervisor::{Domain, DomainReason, DomainState};
    use crate::names::{MACHINE_FORGET, MACHINE_PUT};
    use crate::nft::{LOADING, READING};
    use crate::scope::{Scope, Site, spec};
    use crate::testing::{FakeBridges, FakeFacts, FakeFirewall, FakeHypervisor, FakeNeighbours};

    const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
    const SECOND: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA2";
    const THIRD: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA3";
    const ADDRESS: &str = "192.0.2.10";
    const OWN: &str = "52:54:00:aa:00:01";
    const OTHER: &str = "52:54:00:aa:00:09";
    const THE_PANEL_WAITS: Duration = Duration::from_secs(60);

    struct Node {
        site: Site,
        facts: FakeFacts,
        hypervisor: FakeHypervisor,
        bridges: FakeBridges,
        firewall: FakeFirewall,
        neighbours: FakeNeighbours,
    }

    fn id() -> MachineId {
        MachineId::from(MACHINE.parse::<Id>().unwrap())
    }

    impl Node {
        fn new() -> Self {
            let node = Self {
                site: Site::new(),
                facts: FakeFacts::default(),
                hypervisor: FakeHypervisor::default(),
                bridges: FakeBridges::default(),
                firewall: FakeFirewall::default(),
                neighbours: FakeNeighbours::default(),
            };
            node.put(10, 1, spec()).unwrap();
            node
        }

        fn put(&self, epoch: i64, spec_rev: i64, spec: Value) -> Result<Value, AgentOpError> {
            self.put_of(MACHINE, epoch, spec_rev, spec)
        }

        fn put_of(
            &self,
            machine: &str,
            epoch: i64,
            spec_rev: i64,
            spec: Value,
        ) -> Result<Value, AgentOpError> {
            let args = json!({
                "operation": Id::generate(),
                "machine": machine,
                "epoch": epoch,
                "specRev": spec_rev,
                "spec": spec,
            });
            self.run_under(&self.site.scope(), MACHINE_PUT, args)
        }

        fn change(&self, op: &str, number: Id, epoch: i64) -> Result<Value, AgentOpError> {
            self.change_of(MACHINE, op, number, epoch)
        }

        fn change_of(
            &self,
            machine: &str,
            op: &str,
            number: Id,
            epoch: i64,
        ) -> Result<Value, AgentOpError> {
            let args = json!({ "operation": number, "machine": machine, "epoch": epoch });
            self.run_under(&self.site.scope(), op, args)
        }

        fn check(&self, epoch: i64) -> Result<Value, AgentOpError> {
            let args = json!({ "machine": MACHINE, "epoch": epoch });
            self.run_under(&self.site.scope(), NET_CHECK, args)
        }

        fn run_under(&self, scope: &Scope, op: &str, args: Value) -> Result<Value, AgentOpError> {
            let hypervisor = self.hypervisor.clone();
            let parts = Parts {
                net: Ports {
                    bridges: Arc::new(self.bridges.clone()),
                    firewall: Arc::new(self.firewall.clone()),
                    neighbours: Arc::new(self.neighbours.clone()),
                },
                ..Parts::new(
                    Arc::new(move |_| Box::new(hypervisor.clone())),
                    Arc::new(self.facts.clone()),
                )
            };
            let operations = crate::operations(parts);
            let op = operations.iter().find(|known| known.name() == op).unwrap();
            op.run(scope, args)
        }

        fn epoch(&self) -> Option<i64> {
            self.firewall.rules(id()).map(|rules| rules.epoch())
        }

        fn stands(&self) -> bool {
            self.stands_for(MACHINE)
        }

        fn stands_for(&self, machine: &str) -> bool {
            let policy = self.site.policy();
            let id = MachineId::from(machine.parse::<Id>().unwrap());
            let record = Machines::of(&policy).known(id).unwrap().unwrap();
            let rules = MachineRules::of(&record, &policy).unwrap();
            self.firewall.applied(&rules).unwrap()
        }

        fn describe(&self, state: DomainState) {
            let domain = Domain {
                id: id(),
                name: "web".to_owned(),
                state,
                reason: DomainReason::Unknown,
                autostart: false,
            };
            self.hypervisor.insert(domain, &[OWN]);
        }
    }

    fn key(answer: Result<Value, AgentOpError>) -> String {
        answer.unwrap_err().key().to_owned()
    }

    #[test]
    fn the_rules_are_those_of_the_record_and_stand_for_it_alone() {
        let node = Node::new();
        assert!(!node.stands());
        assert_eq!(
            key(node.change(NET_APPLY, Id::generate(), 9)),
            "vm.machine.error.epoch"
        );
        assert_eq!(node.epoch(), None);
        node.change(NET_APPLY, Id::generate(), 10).unwrap();
        assert!(node.stands());
        let mut moved = spec();
        moved["interfaces"][0]["addresses"] = json!(["192.0.2.77"]);
        node.put(10, 2, moved).unwrap();
        assert!(!node.stands());
        node.put(11, 3, spec()).unwrap();
        node.change(NET_APPLY, Id::generate(), 11).unwrap();
        assert!(node.stands());
        assert_eq!(node.epoch(), Some(11));
    }

    #[test]
    fn a_repeat_does_nothing_while_the_rules_stand_and_puts_them_up_when_the_node_lost_them() {
        let node = Node::new();
        let number = Id::generate();
        node.change(NET_APPLY, number, 10).unwrap();
        node.change(NET_APPLY, number, 10).unwrap();
        node.firewall.flush();
        assert!(!node.stands());
        node.change(NET_APPLY, number, 10).unwrap();
        assert!(node.stands());
        node.firewall.flush();
        let broken = AgentOpError::new("host.error.timeout", "nft did not end");
        node.firewall.fail_next(broken);
        assert_eq!(
            key(node.change(NET_APPLY, number, 10)),
            "host.error.timeout"
        );
        assert!(!node.stands());
    }

    #[test]
    fn whoever_comes_first_after_the_table_is_lost_puts_up_the_rules_of_every_machine() {
        let node = Node::new();
        node.put_of(SECOND, 20, 1, spec()).unwrap();
        node.put_of(THIRD, 30, 1, spec()).unwrap();
        for (machine, epoch) in [(MACHINE, 10), (SECOND, 20)] {
            node.change_of(machine, NET_APPLY, Id::generate(), epoch)
                .unwrap();
        }
        node.firewall.flush();
        let damaged = format!("agent/vm/machines/{THIRD}.json");
        std::fs::write(node.site.path(&damaged), "{").unwrap();
        node.change(NET_APPLY, Id::generate(), 10).unwrap();
        assert!(node.stands() && node.stands_for(SECOND));
        let third = MachineId::from(THIRD.parse::<Id>().unwrap());
        assert_eq!(node.firewall.rules(third), None);
    }

    #[test]
    fn a_network_the_node_does_not_offer_or_cannot_keep_apart_gets_no_machine() {
        let node = Node::new();
        let mut scope = node.site.scope();
        scope.0["bridges"] = json!({ "br0": { "untagged": true } });
        let args = json!({ "operation": Id::generate(), "machine": MACHINE, "epoch": 10 });
        let refused = node.run_under(&scope, NET_APPLY, args).unwrap_err();
        assert_eq!(refused.key(), "host.error.policy");
        assert_eq!(node.epoch(), None);
        for (change, detail) in [
            (
                (|facts| facts.bridges.get_mut("br0").unwrap().vlan_filtering = false)
                    as fn(&mut crate::testing::NodeFacts),
                "does not filter VLANs",
            ),
            (|facts| facts.bridges.clear(), "has no bridge br0"),
        ] {
            node.facts.change(change);
            for refused in [
                node.change(NET_APPLY, Id::generate(), 10).unwrap_err(),
                node.check(10).unwrap_err(),
            ] {
                assert_eq!(refused.key(), "host.error.unavailable");
                assert!(refused.detail().contains(detail), "{refused}");
            }
        }
        assert!(node.neighbours.asked().is_empty());
    }

    #[test]
    fn a_machine_with_a_vlan_gets_no_bridge_whose_ports_begin_in_a_vlan_it_would_keep() {
        let node = Node::new();
        let begins = |vlan| {
            node.facts
                .change(|facts| facts.bridges.get_mut("br0").unwrap().default_vlan = vlan);
        };
        let answers = || [node.change(NET_APPLY, Id::generate(), 10), node.check(10)];
        for vlan in [Some(0), Some(1)] {
            begins(vlan);
            assert!(answers().iter().all(Result::is_ok), "{vlan:?}");
        }
        for (vlan, named) in [(Some(10), "the VLAN 10,"), (None, "does not tell")] {
            begins(vlan);
            for refused in answers().map(Result::unwrap_err) {
                assert_eq!(refused.key(), UNAVAILABLE);
                assert!(refused.detail().contains(named), "{refused}");
                let command = "ip link set br0 type bridge vlan_default_pvid 1";
                assert!(refused.detail().ends_with(command), "{refused}");
            }
        }
        let mut untagged = spec();
        untagged["interfaces"][0]["vlan"] = json!(null);
        node.put(10, 2, untagged).unwrap();
        assert!(answers().iter().all(Result::is_ok));
    }

    #[test]
    fn a_bridge_is_closed_by_every_call_and_one_that_cannot_be_does_not_keep_the_rules_away() {
        let node = Node::new();
        let refusal = AgentOpError::new(UNAVAILABLE, "the bridge br0 runs a spanning tree");
        node.bridges.refuse(Some(refusal));
        let number = Id::generate();
        for _ in 0..2 {
            assert_eq!(key(node.change(NET_APPLY, number, 10)), UNAVAILABLE);
            assert!(node.stands());
            node.firewall.flush();
        }
        node.bridges.refuse(None);
        let broken = AgentOpError::new("host.error.timeout", "nft did not end");
        node.firewall.fail_next(broken);
        assert_eq!(
            key(node.change(NET_APPLY, number, 10)),
            "host.error.timeout"
        );
        assert_eq!(node.bridges.closed(), ["br0".to_owned()].into());
        node.bridges.open_again();
        for _ in 0..2 {
            node.change(NET_APPLY, number, 10).unwrap();
            assert_eq!(node.bridges.closed(), ["br0".to_owned()].into());
            node.bridges.open_again();
        }
        node.check(10).unwrap();
        assert!(node.bridges.closed().is_empty());
    }

    #[test]
    fn the_rules_are_taken_down_only_after_the_machine_is_off() {
        let node = Node::new();
        node.change(NET_APPLY, Id::generate(), 10).unwrap();
        for state in [
            DomainState::Running,
            DomainState::Paused,
            DomainState::Unknown,
        ] {
            node.describe(state);
            let refused = key(node.change(NET_DROP, Id::generate(), 10));
            assert_eq!(refused, "host.error.exists", "{state:?}");
        }
        let number = Id::generate();
        node.hypervisor.disconnect();
        assert_eq!(
            key(node.change(NET_DROP, number, 10)),
            "host.error.unreachable"
        );
        node.hypervisor.reconnect();
        assert!(node.stands());
        node.describe(DomainState::Stopped);
        assert_eq!(
            key(node.change(NET_DROP, Id::generate(), 9)),
            "vm.machine.error.epoch"
        );
        assert!(node.stands());
        for _ in 0..2 {
            node.change(NET_DROP, number, 10).unwrap();
            assert_eq!(node.epoch(), None);
        }
    }

    #[test]
    fn a_machine_the_node_has_no_record_of_loses_its_rules_too_unless_it_runs() {
        let node = Node::new();
        node.change(NET_APPLY, Id::generate(), 10).unwrap();
        node.change(MACHINE_FORGET, Id::generate(), 10).unwrap();
        assert_eq!(node.epoch(), Some(10));
        let number = Id::generate();
        node.hypervisor.disconnect();
        assert_eq!(
            key(node.change(NET_DROP, number, 10)),
            "host.error.unreachable"
        );
        node.hypervisor.reconnect();
        for _ in 0..2 {
            node.change(NET_DROP, number, 10).unwrap();
            assert_eq!(node.epoch(), None);
        }
        node.change_of(SECOND, NET_DROP, Id::generate(), 10)
            .unwrap();
        node.describe(DomainState::Running);
        let refused = key(node.change(NET_DROP, Id::generate(), 10));
        assert_eq!(refused, "host.error.exists");
    }

    #[test]
    fn every_operation_holds_the_lock_of_its_machine() {
        let operations = operations(&Parts::of_host());
        let access = |op: &str| {
            let mut args = json!({ "machine": MACHINE, "epoch": 1 });
            if op != NET_CHECK {
                args["operation"] = json!(Id::generate());
            }
            let known = operations.iter().find(|known| known.name() == op);
            known.unwrap().access(&args).unwrap()
        };
        let object = AgentAccess::Object(MACHINE.to_owned());
        assert_eq!(access(NET_APPLY), object);
        assert_eq!(access(NET_DROP), object);
        assert_eq!(access(NET_CHECK), object);
    }

    #[test]
    fn a_change_is_answered_after_the_longest_nft_may_take_and_before_the_panel_gives_up() {
        for op in operations(&Parts::of_host()) {
            let limit = op.answer_limit().unwrap();
            assert!(limit < THE_PANEL_WAITS, "{}", op.name());
            if op.name() != NET_CHECK {
                assert!(limit > 3 * READING + LOADING, "{}", op.name());
            }
        }
    }

    #[test]
    fn an_address_somebody_else_answers_for_is_busy_and_the_machine_itself_is_nobody_else() {
        let node = Node::new();
        let address = ADDRESS.parse().unwrap();
        node.check(10).unwrap();
        let asked = node.neighbours.asked();
        assert_eq!(asked.len(), 2);
        assert!(
            asked
                .iter()
                .all(|asked| (asked.bridge.as_str(), asked.vlan) == ("br0", Some(120)))
        );
        node.neighbours.occupy("br0", Some(120), address, OWN);
        node.neighbours.occupy("br0", None, address, OTHER);
        node.check(10).unwrap();
        node.neighbours.occupy("br0", Some(120), address, OTHER);
        let busy = node.check(10).unwrap_err();
        assert_eq!(busy.key(), "vm.address.error.busy");
        assert_eq!(busy.detail(), ADDRESS);
        assert!(!crate::errors::passing(busy.key()));
        node.neighbours.leave(address);
        node.check(10).unwrap();
        assert_eq!(key(node.check(9)), "vm.machine.error.epoch");
    }

    #[test]
    fn a_machine_that_is_off_asks_as_itself_and_one_that_may_run_does_not() {
        let node = Node::new();
        let asks_as_itself = || {
            let before = node.neighbours.asked().len();
            node.check(10).unwrap();
            let asked = node.neighbours.asked().split_off(before);
            let from: Vec<_> = asked.iter().map(|question| question.from).collect();
            assert!(from.windows(2).all(|pair| pair[0] == pair[1]));
            from[0].map(|mac| mac.to_string())
        };
        assert_eq!(asks_as_itself().as_deref(), Some(OWN));
        for (state, asks) in [
            (DomainState::Stopped, Some(OWN)),
            (DomainState::Running, None),
            (DomainState::Paused, None),
            (DomainState::Unknown, None),
        ] {
            node.describe(state);
            assert_eq!(asks_as_itself().as_deref(), asks, "{state:?}");
        }
        node.describe(DomainState::Stopped);
        node.hypervisor.disconnect();
        assert_eq!(asks_as_itself(), None);
    }

    #[test]
    fn a_machine_without_addresses_has_nothing_to_ask_about() {
        let node = Node::new();
        let mut bare = spec();
        bare["interfaces"][0]["addresses"] = json!([]);
        node.put(10, 2, bare).unwrap();
        node.check(10).unwrap();
        assert!(node.neighbours.asked().is_empty());
    }
}
