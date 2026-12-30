use std::collections::BTreeMap;
use std::collections::btree_map::IterMut;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};

use crate::tasks::{List, Task};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", transparent)]
pub(crate) struct Book(BTreeMap<Id, Entry>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) struct Entry {
    pub(crate) handled_at: DateTime<Utc>,
    pub(crate) by: Option<By>,
    pub(crate) asked: Option<Asked>,
    pub(crate) run: Option<Run>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct By {
    pub(crate) schedule: String,
    pub(crate) timezone: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct Asked {
    pub(crate) run: Id,
    pub(crate) at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) struct Run {
    pub(crate) id: Id,
    pub(crate) planned_at: DateTime<Utc>,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) manual: bool,
    pub(crate) overlapped: u32,
    pub(crate) boot: String,
    pub(crate) stop: Option<Stop>,
    pub(crate) refused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
pub(crate) enum Stop {
    Asked,
    Suspended,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Dropped {
    pub(crate) task: Id,
    pub(crate) asked: Asked,
    pub(crate) stop: Stop,
}

impl By {
    fn of(task: &Task) -> Self {
        Self {
            schedule: task.schedule.clone(),
            timezone: task.timezone.clone(),
        }
    }
}

impl Run {
    pub(crate) fn job(&self) -> String {
        job_of(self.id)
    }

    pub(crate) fn is_to_end(&self) -> bool {
        self.stop.is_some() || self.refused
    }
}

impl Book {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn entry(&self, task: Id) -> Option<&Entry> {
        self.0.get(&task)
    }

    pub(crate) fn entry_mut(&mut self, task: Id) -> Option<&mut Entry> {
        self.0.get_mut(&task)
    }

    pub(crate) fn entries_mut(&mut self) -> IterMut<'_, Id, Entry> {
        self.0.iter_mut()
    }

    pub(crate) fn runs(&self) -> impl Iterator<Item = &Run> {
        self.0.values().filter_map(|entry| entry.run.as_ref())
    }

    pub(crate) fn follow(&mut self, list: Option<&List>, now: DateTime<Utc>) -> Vec<Dropped> {
        let is_closed = list.is_some_and(List::is_closed);
        let listed: BTreeMap<Id, &Task> = list
            .into_iter()
            .flat_map(List::tasks)
            .map(|task| (task.id, task))
            .collect();
        let mut dropped = Vec::new();
        for (task, entry) in &mut self.0 {
            let stop = match listed.contains_key(task) {
                false => Stop::Removed,
                true if is_closed => Stop::Suspended,
                true => continue,
            };
            if let Some(run) = &mut entry.run {
                run.stop.get_or_insert(stop);
            }
            dropped.extend(entry.asked.take().map(|asked| Dropped {
                task: *task,
                asked,
                stop,
            }));
        }
        self.0
            .retain(|task, entry| entry.run.is_some() || listed.contains_key(task));
        for (task, listed) in &listed {
            let by = (listed.enabled && !is_closed).then(|| By::of(listed));
            let entry = self.0.entry(*task).or_insert_with(|| Entry {
                handled_at: now,
                by: None,
                asked: None,
                run: None,
            });
            if entry.by != by {
                if by.is_some() {
                    entry.handled_at = entry.handled_at.max(now);
                }
                entry.by = by;
            }
        }
        dropped
    }
}

pub(crate) fn job_of(run: Id) -> String {
    run.to_string().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;
    use crate::tasks::tests::{FIRST, SECOND, task};

    const NINE: &str = "2027-01-04T09:00:00Z";
    const TEN: &str = "2027-01-04T10:00:00Z";

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    fn id(text: &str) -> Id {
        text.parse().unwrap()
    }

    fn list(closed: bool, tasks: &[Value]) -> List {
        List::of(closed, serde_json::from_value(json!(tasks)).unwrap()).unwrap()
    }

    fn going(planned: &str) -> Run {
        Run {
            id: Id::generate(),
            planned_at: at(planned),
            started_at: at(planned),
            manual: false,
            overlapped: 0,
            boot: "one".to_owned(),
            stop: None,
            refused: false,
        }
    }

    #[test]
    fn a_task_starts_from_the_moment_it_is_turned_on_changed_or_opened_and_never_goes_back() {
        let on = task(FIRST, json!({}));
        let handled = |book: &Book| book.entry(id(FIRST)).unwrap().handled_at;
        let mut book = Book::default();
        book.follow(Some(&list(false, std::slice::from_ref(&on))), at(NINE));
        assert_eq!(handled(&book), at(NINE));
        let louder = task(FIRST, json!({ "command": "php other.php" }));
        book.follow(Some(&list(false, &[louder])), at(TEN));
        assert_eq!(handled(&book), at(NINE), "the schedule is the same");
        for changed in [
            list(false, &[task(FIRST, json!({ "enabled": false }))]),
            list(true, std::slice::from_ref(&on)),
        ] {
            let mut book = book.clone();
            book.follow(Some(&changed), at(TEN));
            assert_eq!(book.entry(id(FIRST)).unwrap().by, None);
            assert_eq!(handled(&book), at(NINE));
            let opened = list(false, std::slice::from_ref(&on));
            book.follow(Some(&opened), at(TEN));
            assert_eq!(handled(&book), at(TEN));
        }
        let later = task(FIRST, json!({ "schedule": "0 4 * * *" }));
        book.follow(Some(&list(false, &[later])), at(TEN));
        assert_eq!(handled(&book), at(TEN));
        book.follow(Some(&list(false, &[on])), at(NINE));
        assert_eq!(handled(&book), at(TEN), "the clock went back");
    }

    #[test]
    fn a_suspended_or_a_removed_task_is_told_to_end_its_run_and_loses_what_was_asked() {
        let both = [task(FIRST, json!({})), task(SECOND, json!({}))];
        let mut book = Book::default();
        book.follow(Some(&list(false, &both)), at(NINE));
        book.entry_mut(id(FIRST)).unwrap().run = Some(going(NINE));
        let asked = Asked {
            run: Id::generate(),
            at: at(NINE),
        };
        book.entry_mut(id(SECOND)).unwrap().asked = Some(asked);
        for (then, stop) in [
            (Some(list(true, &both)), Stop::Suspended),
            (None, Stop::Removed),
        ] {
            let mut book = book.clone();
            let dropped = book.follow(then.as_ref(), at(TEN));
            let told = Dropped {
                task: id(SECOND),
                asked,
                stop,
            };
            assert_eq!(dropped, [told]);
            assert_eq!(book.runs().next().unwrap().stop, Some(stop));
            assert_eq!(book.entry(id(SECOND)).is_some(), then.is_some());
            book.follow(Some(&list(false, &both)), at(TEN));
            assert_eq!(book.runs().next().unwrap().stop, Some(stop));
        }
    }
}
