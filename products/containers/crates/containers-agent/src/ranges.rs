use std::path::Path;

use keel_containers_rules::policy::{ContainerIds, IDS_PER_CONTAINER, IdRange, Span};

use crate::accounts::Accounts;
use crate::error::Error;
use crate::lock::Guard;

#[derive(Clone, Copy, Debug)]
pub struct Ranges {
    range: IdRange,
}

impl Ranges {
    pub fn check(range: IdRange, etc: &Path, uid_range: Option<Span>) -> Result<Self, Error> {
        if let Some(span) = uid_range
            && range.overlap(&[span]).is_some()
        {
            return Err(Error::Overlap {
                with: "the uid_range of the policy".to_owned(),
                from: span.from(),
                to: span.to(),
            });
        }
        let whole = Span::new(range.from(), range.to()).ok_or(Error::NotPlain)?;
        if let Some(claim) = Accounts::read(etc)?.claim(whole) {
            return Err(claim.overlap());
        }
        Ok(Self { range })
    }

    pub fn allocate(&self, guard: &Guard<'_>, engine: &[Span]) -> Result<ContainerIds, Error> {
        let containers = guard.store().containers();
        let recorded = containers.whole()?;
        let recorded = recorded
            .iter()
            .filter_map(|entry| Span::counted(entry.container.first_id?, IDS_PER_CONTAINER));
        let taken: Vec<Span> = engine.iter().copied().chain(recorded).collect();
        let slot = containers.next_range(guard, self.range.slots(), |slot| {
            is_free(self.range, slot, &taken)
        })?;
        slot.and_then(|slot| self.range.slot(slot))
            .ok_or(Error::NoRangeLeft {
                from: self.range.from(),
                to: self.range.to(),
                containers: self.range.slots(),
            })
    }
}

fn is_free(range: IdRange, slot: u32, taken: &[Span]) -> bool {
    range.slot(slot).is_some_and(|ids| {
        let last = ids.first() + (ids.count() - 1);
        taken
            .iter()
            .all(|span| last < span.from() || span.to() < ids.first())
    })
}

#[cfg(test)]
mod tests {
    use keel_containers_rules::policy::Policy;
    use serde_json::json;

    use super::*;

    const FROM: u32 = 700_000_000;

    #[test]
    fn a_range_is_free_when_no_number_of_another_reaches_it() {
        let to = FROM + 3 * IDS_PER_CONTAINER - 1;
        let policy = Policy::parse(&json!({
            "id_range": { "from": FROM, "to": to },
            "site_users": { "from": 100_000, "to": 165_535 },
        }))
        .unwrap();
        let free = |from: u32, to: u32| -> Vec<u32> {
            let taken = [Span::new(from, to).unwrap()];
            (0..4)
                .filter(|slot| is_free(policy.id_range(), *slot, &taken))
                .collect()
        };
        let slot = |place: u32| FROM + place * IDS_PER_CONTAINER;
        assert_eq!(free(0, slot(0) - 1), [0, 1, 2]);
        assert_eq!(free(0, slot(0)), [1, 2]);
        assert_eq!(free(slot(1) - 1, slot(1) - 1), [1, 2]);
        assert_eq!(free(slot(1), slot(1)), [0, 2]);
        assert_eq!(free(slot(0), slot(2) - 1), [2]);
        assert!(free(slot(0) + 5, slot(2)).is_empty());
        assert!(free(0, u32::MAX).is_empty());
    }
}
