use std::path::Path;

use keel_containers_rules::policy::{ContainerIds, IDS_PER_CONTAINER, IdRange, Span};

use crate::dir::Dir;
use crate::error::Error;
use crate::lock::Guard;

const LIMIT: u64 = 8 << 20;

#[derive(Clone, Copy)]
enum Table {
    Users,
    Groups,
    Lent,
}

const TABLES: [(&str, Table); 4] = [
    ("passwd", Table::Users),
    ("group", Table::Groups),
    ("subuid", Table::Lent),
    ("subgid", Table::Lent),
];

#[derive(Clone, Copy, Debug)]
pub struct Ranges {
    range: IdRange,
}

impl Ranges {
    pub fn check(range: IdRange, etc: &Path, uid_range: Option<Span>) -> Result<Self, Error> {
        if let Some(span) = uid_range
            && range.overlap(&[span]).is_some()
        {
            return Err(overlap("the uid_range of the policy".to_owned(), span));
        }
        let dir = Dir::open(etc, etc, 0)?;
        for (file, table) in TABLES {
            let path = dir.path_of(file)?;
            let Some(bytes) = dir.read_of_any_owner(file, LIMIT)? else {
                if matches!(table, Table::Lent) {
                    continue;
                }
                return Err(Error::Missing { path });
            };
            for (place, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
                if line.trim().is_empty() || line.starts_with(['#', '+', '-']) {
                    continue;
                }
                let spans = table.spans(line).ok_or_else(|| Error::Accounts {
                    path: path.clone(),
                    line: place + 1,
                })?;
                if let Some(span) = range.overlap(&spans) {
                    let name = line.split(':').next().unwrap_or_default();
                    return Err(overlap(format!("{name} in {}", path.display()), span));
                }
            }
        }
        Ok(Self { range })
    }

    pub fn allocate(&self, guard: &Guard<'_>, engine: &[Span]) -> Result<ContainerIds, Error> {
        let recorded = guard.store().containers().whole()?;
        let recorded = recorded
            .iter()
            .filter_map(|entry| Span::counted(entry.container.first_id?, IDS_PER_CONTAINER));
        let taken: Vec<Span> = engine.iter().copied().chain(recorded).collect();
        first_free(self.range, &taken).ok_or(Error::NoRangeLeft {
            from: self.range.from(),
            to: self.range.to(),
            containers: self.range.slots(),
        })
    }
}

impl Table {
    fn spans(self, line: &str) -> Option<Vec<Span>> {
        let fields: Vec<&str> = line.split(':').collect();
        let number = |place: usize| fields.get(place)?.parse::<u32>().ok();
        match self {
            Self::Users => Some(vec![
                Span::counted(number(2)?, 1)?,
                Span::counted(number(3)?, 1)?,
            ]),
            Self::Groups => Some(vec![Span::counted(number(2)?, 1)?]),
            Self::Lent => {
                let (from, count) = (number(1)?, number(2)?);
                let Some(more) = count.checked_sub(1) else {
                    return Some(Vec::new());
                };
                Some(vec![Span::new(from, from.saturating_add(more))?])
            }
        }
    }
}

fn overlap(with: String, span: Span) -> Error {
    Error::Overlap {
        with,
        from: span.from(),
        to: span.to(),
    }
}

fn first_free(range: IdRange, taken: &[Span]) -> Option<ContainerIds> {
    (0..range.slots())
        .filter_map(|slot| range.slot(slot))
        .find(|ids| !taken.iter().any(|span| meets(*ids, *span)))
}

fn meets(ids: ContainerIds, span: Span) -> bool {
    let last = ids.first() + (ids.count() - 1);
    span.from() <= last && ids.first() <= span.to()
}

#[cfg(test)]
mod tests {
    use keel_containers_rules::policy::Policy;
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    const FROM: u32 = 700_000_000;

    fn range(slots: u32) -> IdRange {
        let to = FROM + slots * IDS_PER_CONTAINER - 1;
        Policy::parse(&json!({ "id_range": { "from": FROM, "to": to } }))
            .unwrap()
            .id_range()
    }

    fn first(taken: &[(u32, u32)]) -> Option<u32> {
        let taken: Vec<Span> = taken
            .iter()
            .map(|(from, to)| Span::new(*from, *to).unwrap())
            .collect();
        first_free(range(3), &taken).map(ContainerIds::first)
    }

    #[test]
    fn a_range_is_the_first_that_no_number_of_another_reaches() {
        let slot = |place: u32| FROM + place * IDS_PER_CONTAINER;
        assert_eq!(first(&[]), Some(slot(0)));
        assert_eq!(first(&[(0, slot(0) - 1)]), Some(slot(0)));
        assert_eq!(first(&[(0, slot(0))]), Some(slot(1)));
        assert_eq!(first(&[(slot(1) - 1, slot(1) - 1)]), Some(slot(1)));
        assert_eq!(first(&[(slot(1), slot(1))]), Some(slot(0)));
        assert_eq!(first(&[(slot(0), slot(2) - 1)]), Some(slot(2)));
        assert_eq!(first(&[(slot(0), slot(2))]), None);
        assert_eq!(first(&[(0, u32::MAX)]), None);
    }

    proptest! {
        #[test]
        fn a_given_range_never_meets_a_taken_one(
            starts in proptest::collection::vec((0u32..20 * IDS_PER_CONTAINER, 0u32..200_000), 0..12)
        ) {
            let taken: Vec<Span> = starts
                .iter()
                .map(|(start, more)| Span::new(FROM + start, FROM + start + more).unwrap())
                .collect();
            let range = range(16);
            let free = |ids: ContainerIds| !taken.iter().any(|span| meets(ids, *span));
            match first_free(range, &taken) {
                Some(ids) => {
                    prop_assert!(free(ids));
                    prop_assert!((0..range.slots())
                        .filter_map(|slot| range.slot(slot))
                        .take_while(|earlier| *earlier != ids)
                        .all(|earlier| !free(earlier)));
                }
                None => prop_assert!((0..range.slots())
                    .filter_map(|slot| range.slot(slot))
                    .all(|ids| !free(ids))),
            }
        }
    }
}
