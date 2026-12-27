use std::net::IpAddr;
use std::time::{Duration, SystemTime};

use keel_containers_rules::ports::{Protocol, Taken};
use serde::{Deserialize, Serialize};

use crate::closed::Down;
use crate::error::Error;
use crate::lock::Guard;
use crate::names::EngineName;
use crate::operations::seconds;
use crate::store::Store;
use crate::stored;

const FILE: &str = "vacated.json";
const HELD: Duration = Duration::from_secs(10 * 60);
const MOST: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vacated {
    name: EngineName,
    address: IpAddr,
    port: u16,
    until: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct VacatedList<'a> {
    store: &'a Store,
}

impl Vacated {
    fn place(&self) -> Taken {
        Taken {
            address: self.address,
            port: self.port,
            protocol: Protocol::Tcp,
        }
    }

    fn down(&self) -> Down {
        Down {
            container: None,
            name: self.name.clone(),
            place: self.place(),
        }
    }
}

impl<'a> VacatedList<'a> {
    pub(crate) fn new(store: &'a Store) -> Self {
        Self { store }
    }

    pub(crate) fn closed(self, now: SystemTime) -> Vec<Down> {
        let now = seconds(now);
        let kept = self.read().unwrap_or_default();
        let closed = kept.iter().filter(|one| one.until > now);
        closed.map(Vacated::down).collect()
    }

    pub(crate) fn known(self) -> Vec<Taken> {
        let kept = self.read().unwrap_or_default();
        kept.iter().map(Vacated::place).collect()
    }

    pub(crate) fn add(
        self,
        guard: &Guard<'_>,
        name: &EngineName,
        left: &[Taken],
        now: SystemTime,
    ) -> Result<(), Error> {
        let until = seconds(now) + HELD.as_secs();
        self.change(guard, |kept| {
            for place in left.iter().filter(|place| place.can_be_refused()) {
                kept.retain(|one| one.place() != *place);
                kept.push(Vacated {
                    name: name.clone(),
                    address: place.address,
                    port: place.port,
                    until,
                });
            }
            let surplus = kept.len().saturating_sub(MOST);
            if surplus > 0 {
                tracing::warn!(surplus, "the ports left first are given back early");
                kept.drain(..surplus);
            }
        })
    }

    pub(crate) fn prune(self, guard: &Guard<'_>, now: SystemTime) -> Result<(), Error> {
        let now = seconds(now);
        let latest = now + HELD.as_secs();
        self.change(guard, |kept| {
            kept.retain(|one| one.until > now);
            for one in kept {
                one.until = one.until.min(latest);
            }
        })
    }

    fn change(
        self,
        guard: &Guard<'_>,
        change: impl FnOnce(&mut Vec<Vacated>),
    ) -> Result<(), Error> {
        guard.holds(self.store)?;
        let before = self.read();
        let mut after = before.clone().unwrap_or_default();
        change(&mut after);
        if before.as_ref() != Some(&after) {
            stored::save(&self.store.root, FILE, &after)?;
        }
        Ok(())
    }

    fn read(self) -> Option<Vec<Vacated>> {
        match stored::load(&self.store.root, FILE) {
            Ok(kept) => Some(kept.unwrap_or_default()),
            Err(error) => {
                tracing::error!(%error, "the ports left lately are not known");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn at(port: u16) -> Taken {
        Taken {
            address: IpAddr::from([127, 0, 0, 1]),
            port,
            protocol: Protocol::Tcp,
        }
    }

    #[test]
    fn a_port_left_by_a_container_is_closed_for_ten_minutes_and_no_clock_makes_it_longer() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap().join("state");
        let store = Store::open(&root, nix::unistd::geteuid().as_raw()).unwrap();
        let guard = store
            .lock(Instant::now() + Duration::from_secs(10))
            .unwrap();
        let list = VacatedList::new(&store);
        let name = EngineName::new("magazine").unwrap();
        let closed = |now| -> Vec<Taken> {
            let closed = list.closed(now).into_iter();
            closed.map(|down| down.place).collect()
        };
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let elsewhere = Taken {
            address: IpAddr::from([192, 0, 2, 10]),
            ..at(18080)
        };
        assert!(closed(start).is_empty());
        let left = [at(18080), elsewhere, at(443)];
        list.add(&guard, &name, &left, start).unwrap();
        assert_eq!(closed(start + HELD - Duration::from_secs(1)), [at(18080)]);
        assert!(closed(start + HELD).is_empty());

        let earlier = start - Duration::from_secs(500_000);
        list.prune(&guard, earlier).unwrap();
        assert_eq!(closed(earlier), [at(18080)]);
        assert!(closed(earlier + HELD).is_empty());
        list.prune(&guard, earlier + HELD).unwrap();
        assert!(list.read().unwrap().is_empty());

        let many: Vec<Taken> = (0..=1024).map(|place| at(20_000 + place)).collect();
        list.add(&guard, &name, &many, start).unwrap();
        assert_eq!(closed(start), many[1..]);

        std::fs::write(root.join(FILE), "{").unwrap();
        assert!(closed(start).is_empty());
        list.prune(&guard, start).unwrap();
        assert_eq!(list.read(), Some(Vec::new()));
    }
}
