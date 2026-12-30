use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use keel::prelude::AgentOpError;

use super::held;
use crate::MachineId;
use crate::firewall::{MachineRules, Others};
use crate::mac::Mac;
use crate::neighbours::{Answer, Question};
use crate::ops::net::{Bridges, Firewall, Neighbours};

#[derive(Clone, Default)]
pub struct FakeFirewall(Arc<Mutex<Table>>);

#[derive(Default)]
struct Table {
    stands: bool,
    standing: BTreeMap<MachineId, MachineRules>,
    failures: Vec<AgentOpError>,
}

#[derive(Clone, Default)]
pub struct FakeBridges(Arc<Mutex<Closed>>);

#[derive(Default)]
struct Closed {
    bridges: BTreeSet<String>,
    refusal: Option<AgentOpError>,
}

#[derive(Clone, Default)]
pub struct FakeNeighbours(Arc<Mutex<Segment>>);

#[derive(Default)]
struct Segment {
    occupied: BTreeSet<(String, Option<u16>, IpAddr, Mac)>,
    asked: Vec<Question>,
}

impl FakeBridges {
    pub fn closed(&self) -> BTreeSet<String> {
        held(&self.0).bridges.clone()
    }

    pub fn refuse(&self, refusal: Option<AgentOpError>) {
        held(&self.0).refusal = refusal;
    }

    pub fn open_again(&self) {
        held(&self.0).bridges.clear();
    }
}

impl Bridges for FakeBridges {
    fn close(&self, bridge: &str) -> Result<(), AgentOpError> {
        let mut closed = held(&self.0);
        if let Some(refusal) = &closed.refusal {
            return Err(refusal.clone());
        }
        closed.bridges.insert(bridge.to_owned());
        Ok(())
    }
}

impl FakeFirewall {
    pub fn rules(&self, id: MachineId) -> Option<MachineRules> {
        held(&self.0).standing.get(&id).cloned()
    }

    pub fn flush(&self) {
        let mut table = held(&self.0);
        table.stands = false;
        table.standing.clear();
    }

    pub fn fail_next(&self, error: AgentOpError) {
        held(&self.0).failures.push(error);
    }
}

impl Table {
    fn attempt(&mut self) -> Result<&mut Self, AgentOpError> {
        self.failures.pop().map_or(Ok(self), Err)
    }
}

impl Firewall for FakeFirewall {
    fn apply(&self, rules: &MachineRules, others: &Others<'_>) -> Result<(), AgentOpError> {
        let mut table = held(&self.0);
        let table = table.attempt()?;
        if !table.stands {
            let others = others()?.into_iter();
            table
                .standing
                .extend(others.map(|other| (other.machine(), other)));
            table.stands = true;
        }
        table.standing.insert(rules.machine(), rules.clone());
        Ok(())
    }

    fn remove(&self, machine: MachineId) -> Result<(), AgentOpError> {
        held(&self.0).attempt()?.standing.remove(&machine);
        Ok(())
    }

    fn applied(&self, rules: &MachineRules) -> Result<bool, AgentOpError> {
        let mut table = held(&self.0);
        let known = table.attempt()?.standing.get(&rules.machine());
        Ok(known == Some(rules))
    }
}

impl FakeNeighbours {
    pub fn occupy(&self, bridge: &str, vlan: Option<u16>, address: IpAddr, mac: &str) {
        let mac = Mac::of_card(mac).expect("the MAC of a card");
        let mut segment = held(&self.0);
        segment
            .occupied
            .insert((bridge.to_owned(), vlan, address, mac));
    }

    pub fn leave(&self, address: IpAddr) {
        let occupied = &mut held(&self.0).occupied;
        occupied.retain(|(_, _, taken, _)| *taken != address);
    }

    pub fn asked(&self) -> Vec<Question> {
        held(&self.0).asked.clone()
    }
}

impl Neighbours for FakeNeighbours {
    fn ask(&self, questions: &[Question]) -> Result<Vec<Answer>, AgentOpError> {
        let mut segment = held(&self.0);
        segment.asked.extend_from_slice(questions);
        let occupied = segment.occupied.iter();
        Ok(occupied
            .filter(|(bridge, vlan, address, _)| {
                questions.iter().any(|question| {
                    (&question.bridge, &question.vlan, &question.address) == (bridge, vlan, address)
                })
            })
            .map(|(_, _, address, mac)| Answer {
                address: *address,
                mac: *mac,
            })
            .collect())
    }
}
