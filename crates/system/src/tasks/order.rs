use std::collections::{BTreeMap, BTreeSet};

use super::entity::job;

pub const OUTSIDE_CEILING: [&str; 2] = ["update", "restart"];

#[derive(Clone, Copy, Debug)]
pub(super) struct Slot<'a> {
    class: &'a str,
    keys: &'a [String],
}

impl<'a> Slot<'a> {
    pub fn of(row: &'a job::Model) -> Self {
        Self {
            class: &row.class,
            keys: row.sequence.as_deref().unwrap_or_default(),
        }
    }

    fn counted(self) -> bool {
        !OUTSIDE_CEILING.contains(&self.class)
    }
}

#[derive(Default)]
struct Held<'a> {
    classes: BTreeSet<&'a str>,
    whole: BTreeSet<&'a str>,
    keys: BTreeSet<(&'a str, &'a str)>,
}

impl<'a> Held<'a> {
    fn hold(&mut self, slot: Slot<'a>) {
        self.classes.insert(slot.class);
        if slot.keys.is_empty() {
            self.whole.insert(slot.class);
        }
        self.keys
            .extend(slot.keys.iter().map(|key| (slot.class, key.as_str())));
    }

    fn blocks(&self, slot: Slot<'_>) -> bool {
        if slot.keys.is_empty() {
            return self.classes.contains(slot.class);
        }
        let taken = |key: &String| self.keys.contains(&(slot.class, key.as_str()));
        self.whole.contains(slot.class) || slot.keys.iter().any(taken)
    }
}

pub(super) fn startable(
    running: &[Slot<'_>],
    queued: &[Slot<'_>],
    max_running: usize,
) -> Vec<bool> {
    let max_of_class = max_running / 2;
    let mut total = 0;
    let mut by_class = BTreeMap::new();
    let mut held = Held::default();
    for slot in running {
        held.hold(*slot);
        if slot.counted() {
            total += 1;
            *by_class.entry(slot.class).or_insert(0) += 1;
        }
    }
    let mut starts = Vec::with_capacity(queued.len());
    for slot in queued {
        let of_class = by_class.entry(slot.class).or_insert(0);
        let room = !slot.counted() || (total < max_running && *of_class < max_of_class);
        let start = room && !held.blocks(*slot);
        held.hold(*slot);
        if start && slot.counted() {
            total += 1;
            *of_class += 1;
        }
        starts.push(start);
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(running: &[&str], queued: &[&str], max_running: usize) -> String {
        let owned = |rows: &[&str]| -> Vec<(String, Vec<String>)> {
            rows.iter()
                .map(|row| {
                    let mut parts = row.split(' ').map(str::to_owned);
                    (parts.next().unwrap_or_default(), parts.collect())
                })
                .collect()
        };
        let (running, queued) = (owned(running), owned(queued));
        let running: Vec<Slot<'_>> = running.iter().map(slot).collect();
        let queued: Vec<Slot<'_>> = queued.iter().map(slot).collect();
        startable(&running, &queued, max_running)
            .into_iter()
            .map(|start| if start { '+' } else { '-' })
            .collect()
    }

    fn slot((class, keys): &(String, Vec<String>)) -> Slot<'_> {
        Slot { class, keys }
    }

    #[test]
    fn no_more_than_the_ceiling_start_and_one_class_takes_at_most_half_of_it() {
        assert_eq!(
            starts(&[], &["a 1", "a 2", "a 3", "b 1", "b 2", "c 1"], 4),
            "++-++-"
        );
        assert_eq!(
            starts(&["a 1", "b 1"], &["a 2", "a 3", "b 2", "c 1"], 4),
            "+-+-"
        );
        assert_eq!(
            starts(&[], &["a 1", "a 2", "a 3", "b 1", "c 1", "d 1"], 5),
            "++-+++"
        );
    }

    #[test]
    fn the_classes_of_the_update_and_the_restart_are_neither_counted_nor_held_by_the_ceiling() {
        assert_eq!(
            starts(
                &["a 1", "a 2", "b 1", "b 2"],
                &["c 1", "update", "restart"],
                4
            ),
            "-++"
        );
        assert_eq!(
            starts(
                &["update", "restart"],
                &["a 1", "a 2", "b 1", "b 2", "c 1", "update"],
                4
            ),
            "++++--"
        );
    }

    #[test]
    fn jobs_of_one_class_overlap_unless_they_share_a_key() {
        assert_eq!(
            starts(&[], &["vm 1", "vm 2", "vm 2 3", "disk 1"], 32),
            "++-+"
        );
        assert_eq!(starts(&["vm 1 2"], &["vm 2", "vm 3", "disk 2"], 32), "-++");
    }

    #[test]
    fn a_job_that_cannot_start_reserves_every_key_it_waits_for() {
        assert_eq!(
            starts(&["vm 1"], &["vm 1 2", "vm 2 3", "vm 3", "vm 4"], 32),
            "---+"
        );
    }

    #[test]
    fn a_job_without_keys_is_alone_in_its_class_and_a_waiting_one_reserves_it() {
        assert_eq!(starts(&[], &["a", "a", "b", "a 1"], 32), "+-+-");
        assert_eq!(starts(&["a"], &["a", "a 1", "b 1"], 32), "--+");
        assert_eq!(starts(&["a 1"], &["a 2", "a", "a 3", "b 1"], 32), "+--+");
    }
}
