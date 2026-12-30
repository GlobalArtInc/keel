use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde_json;
use keel::types::without_value;

use crate::folder::Folder;
use crate::ops::ERROR_IO;

const RESULTS: &str = "results";
const SERIES: &str = "series";
const KEPT_MAX: usize = 5000;
const BYTES_MAX: u64 = 50 * 1024 * 1024;
const RESULT_MAX: u64 = 256 * 1024;
const PAGE_MAX: usize = 100;
const PAGE_BYTES: usize = 1024 * 1024;
const DIGITS: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Outcome {
    Done,
    Failed,
    Time,
    Memory,
    Stopped,
    Interrupted,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Ended {
    pub(crate) run: Id,
    pub(crate) task: Id,
    pub(crate) account: String,
    pub(crate) outcome: Outcome,
    pub(crate) reason: Option<String>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) signal: Option<String>,
    pub(crate) planned_at: DateTime<Utc>,
    pub(crate) started_at: Option<DateTime<Utc>>,
    pub(crate) finished_at: DateTime<Utc>,
    pub(crate) manual: bool,
    pub(crate) times: u32,
    pub(crate) overlapped: u32,
    pub(crate) output: Option<String>,
    pub(crate) output_cut: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Taken {
    series: Option<Id>,
    runs: Vec<Numbered>,
    more: bool,
    lost: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Numbered {
    number: u64,
    #[serde(flatten)]
    ended: Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Series {
    id: Id,
    last: u64,
    lost: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    number: u64,
    account: String,
    run: Id,
}

#[derive(Clone)]
pub(crate) struct Results {
    base: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl Series {
    fn new(last: u64, lost: u64) -> Self {
        Self {
            id: Id::generate(),
            last,
            lost,
        }
    }
}

impl Name {
    fn file(&self) -> String {
        let Self {
            number,
            account,
            run,
        } = self;
        format!("{number:0DIGITS$}.{account}.{run}")
    }
}

impl FromStr for Name {
    type Err = ();

    fn from_str(file: &str) -> std::result::Result<Self, ()> {
        let mut parts = file.split('.');
        let (Some(number), Some(account), Some(run), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(());
        };
        let name = Self {
            number: number.parse().map_err(drop)?,
            account: account.to_owned(),
            run: run.parse().map_err(drop)?,
        };
        if name.file() == file {
            Ok(name)
        } else {
            Err(())
        }
    }
}

impl Results {
    pub(crate) fn at(base: impl Into<PathBuf>, lock: Arc<Mutex<()>>) -> Self {
        Self {
            base: base.into(),
            lock,
        }
    }

    fn alone(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, ended: &Ended) -> Result<(), AgentOpError> {
        let _alone = self.alone();
        let folder = Folder::made(&self.base, RESULTS)?;
        let names = names(&folder)?;
        if names.iter().any(|name| name.run == ended.run) {
            return Ok(());
        }
        let series = match series(&folder)? {
            Some(series) => series,
            None => renewed(&folder, &names, 0)?,
        };
        let name = Name {
            number: last_of(&names).max(series.last) + 1,
            account: ended.account.clone(),
            run: ended.run,
        };
        write(&folder, &name.file(), ended)
    }

    pub(crate) fn take(&self, of: Option<Id>, after: u64) -> Result<Taken, AgentOpError> {
        let _alone = self.alone();
        let Some(folder) = Folder::of(&self.base, RESULTS)? else {
            return Ok(Taken {
                series: None,
                runs: Vec::new(),
                more: false,
                lost: 0,
            });
        };
        let mut names = names(&folder)?;
        let mut series = match series(&folder)? {
            Some(series) => series,
            None => renewed(&folder, &names, 0)?,
        };
        let last = last_of(&names).max(series.last);
        if of == Some(series.id) {
            if after > last {
                series = renewed(&folder, &names, series.lost)?;
            } else {
                let rest = names.partition_point(|name| name.number <= after);
                let known: Vec<String> = names.drain(..rest).map(|name| name.file()).collect();
                if !known.is_empty() {
                    series.last = last;
                    write(&folder, SERIES, &series)?;
                    folder.drop_all(known.iter().map(String::as_str))?;
                }
            }
        }
        let (mut runs, mut bytes, mut unread) = (Vec::new(), 0, Vec::new());
        let mut left = names.iter();
        for name in left.by_ref() {
            let file = name.file();
            match read(&folder, &file) {
                Ok((ended, size)) => {
                    bytes += size;
                    runs.push(Numbered {
                        number: name.number,
                        ended,
                    });
                }
                Err(error) => {
                    tracing::warn!(
                        detail = error.detail(),
                        "the result of a run of a task cannot be read and is counted as lost"
                    );
                    unread.push(file);
                }
            }
            if runs.len() == PAGE_MAX || bytes >= PAGE_BYTES {
                break;
            }
        }
        let more = left.next().is_some();
        lose(&folder, &mut series, last, &unread)?;
        Ok(Taken {
            series: Some(series.id),
            runs,
            more,
            lost: series.lost,
        })
    }

    pub(crate) fn trim(&self) -> Result<(), AgentOpError> {
        self.trim_to(KEPT_MAX, BYTES_MAX)
    }

    fn trim_to(&self, most: usize, bytes: u64) -> Result<(), AgentOpError> {
        let _alone = self.alone();
        let Some(folder) = Folder::of(&self.base, RESULTS)? else {
            return Ok(());
        };
        folder.drop_staged()?;
        let names = names(&folder)?;
        let (mut kept, mut taken) = (0, 0);
        for name in names.iter().rev() {
            taken += folder.size(&name.file())?;
            if kept == most || taken > bytes {
                break;
            }
            kept += 1;
        }
        if kept == names.len() {
            return Ok(());
        }
        let old: Vec<String> = names[..names.len() - kept].iter().map(Name::file).collect();
        let mut series = match series(&folder)? {
            Some(series) => series,
            None => renewed(&folder, &names, 0)?,
        };
        tracing::warn!(
            lost = old.len(),
            "the panel did not take the results of the tasks for long, and the oldest are gone"
        );
        let last = last_of(&names).max(series.last);
        lose(&folder, &mut series, last, &old)
    }

    pub(crate) fn forget(&self, account: &str) -> Result<(), AgentOpError> {
        let _alone = self.alone();
        let Some(folder) = Folder::of_any_mode(&self.base, RESULTS)? else {
            return Ok(());
        };
        let names = names(&folder)?;
        let gone: Vec<String> = names
            .iter()
            .filter(|name| name.account == account)
            .map(Name::file)
            .collect();
        if gone.is_empty() {
            return Ok(());
        }
        let mut series = match series(&folder)? {
            Some(series) => series,
            None => renewed(&folder, &names, 0)?,
        };
        series.last = last_of(&names).max(series.last);
        write(&folder, SERIES, &series)?;
        folder.drop_all(gone.iter().map(String::as_str))
    }
}

fn names(folder: &Folder) -> Result<Vec<Name>, AgentOpError> {
    let files = folder.names()?;
    let mut names: Vec<Name> = files.iter().filter_map(|file| file.parse().ok()).collect();
    names.sort_by_key(|name| name.number);
    Ok(names)
}

fn last_of(names: &[Name]) -> u64 {
    names.last().map_or(0, |name| name.number)
}

fn series(folder: &Folder) -> Result<Option<Series>, AgentOpError> {
    let Some(bytes) = folder.read(SERIES, RESULT_MAX)? else {
        return Ok(None);
    };
    match serde_json::from_slice(&bytes) {
        Ok(series) => Ok(Some(series)),
        Err(error) => {
            tracing::warn!(detail = %without_value(&error), "the numbers of the results of the tasks cannot be read, a new series begins");
            Ok(None)
        }
    }
}

fn renewed(folder: &Folder, names: &[Name], lost: u64) -> Result<Series, AgentOpError> {
    let series = Series::new(last_of(names), lost);
    write(folder, SERIES, &series)?;
    Ok(series)
}

fn lose(
    folder: &Folder,
    series: &mut Series,
    last: u64,
    files: &[String],
) -> Result<(), AgentOpError> {
    if files.is_empty() {
        return Ok(());
    }
    series.last = last;
    series.lost += files.len() as u64;
    write(folder, SERIES, series)?;
    folder.drop_all(files.iter().map(String::as_str))
}

fn write<T: Serialize>(folder: &Folder, file: &str, what: &T) -> Result<(), AgentOpError> {
    let text = serde_json::to_vec(what)
        .map_err(|error| AgentOpError::new(ERROR_IO, without_value(&error)))?;
    folder.replace(file, &text)
}

fn read(folder: &Folder, file: &str) -> Result<(Ended, usize), AgentOpError> {
    let bytes = folder
        .read(file, RESULT_MAX)?
        .ok_or_else(|| folder.refused(file, "it is gone"))?;
    let ended = serde_json::from_slice(&bytes)
        .map_err(|error| folder.refused(file, &without_value(&error)))?;
    Ok((ended, bytes.len()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    const AT: &str = "2027-01-04T09:00:00Z";

    fn results() -> (TempDir, Results) {
        let base = tempfile::tempdir().unwrap();
        fs::create_dir_all(base.path().join("var/lib")).unwrap();
        let results = Results::at(base.path(), Arc::default());
        (base, results)
    }

    fn ended(account: &str, output: &str) -> Ended {
        let at: DateTime<Utc> = AT.parse().unwrap();
        Ended {
            run: Id::generate(),
            task: Id::generate(),
            account: account.to_owned(),
            outcome: Outcome::Done,
            reason: None,
            exit_code: None,
            signal: None,
            planned_at: at,
            started_at: Some(at),
            finished_at: at,
            manual: false,
            times: 1,
            overlapped: 0,
            output: Some(output.to_owned()),
            output_cut: false,
        }
    }

    fn numbers(taken: &Taken) -> Vec<u64> {
        taken.runs.iter().map(|run| run.number).collect()
    }

    #[test]
    fn a_result_is_handed_out_until_its_number_comes_back_and_no_number_is_given_twice() {
        let (_base, results) = results();
        let nothing = results.take(None, 7).unwrap();
        assert_eq!((nothing.series, nothing.runs.len()), (None, 0));
        let first = ended("alice", "one");
        for _ in 0..2 {
            results.add(&first).unwrap();
        }
        results.add(&ended("bob", "two")).unwrap();
        let taken = results.take(None, 0).unwrap();
        assert_eq!(numbers(&taken), [1, 2]);
        assert_eq!(taken.runs[0].ended, first);
        let again = results.take(taken.series, 0).unwrap();
        assert_eq!((again.series, numbers(&again)), (taken.series, vec![1, 2]));
        let rest = results.take(taken.series, 2).unwrap();
        assert_eq!((rest.series, rest.runs.len()), (taken.series, 0));
        results.add(&ended("bob", "three")).unwrap();
        assert_eq!(numbers(&results.take(taken.series, 2).unwrap()), [3]);
        results.forget("bob").unwrap();
        results.add(&ended("carol", "four")).unwrap();
        assert_eq!(numbers(&results.take(taken.series, 3).unwrap()), [4]);
    }

    #[test]
    fn a_panel_that_knows_another_series_or_a_later_number_gets_everything_and_loses_nothing() {
        let (base, results) = results();
        results.add(&ended("alice", "one")).unwrap();
        results.add(&ended("alice", "two")).unwrap();
        let known = results.take(None, 0).unwrap().series;
        let other = results.take(Some(Id::generate()), 2).unwrap();
        assert_eq!((other.series, numbers(&other)), (known, vec![1, 2]));
        let ahead = results.take(known, 90).unwrap();
        assert_ne!(ahead.series, known);
        assert_eq!(numbers(&ahead), [1, 2]);
        let folder = base.path().join("var/lib/keel-schedule/results");
        fs::write(folder.join("series"), "half").unwrap();
        let healed = results.take(ahead.series, 2).unwrap();
        assert_ne!(healed.series, ahead.series);
        assert_eq!(numbers(&healed), [1, 2]);
    }

    #[test]
    fn what_a_power_cut_left_half_written_is_cleared_and_no_result_goes_with_it() {
        let (base, results) = results();
        results.add(&ended("alice", "one")).unwrap();
        let folder = base.path().join("var/lib/keel-schedule/results");
        let files = || {
            let files = fs::read_dir(&folder).unwrap();
            let mut names: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
            names.sort();
            names
        };
        let whole = files();
        for name in &whole {
            let half = format!("{}.new", name.to_str().unwrap());
            fs::write(folder.join(half), "half").unwrap();
        }
        assert_eq!(files().len(), 4);
        results.trim().unwrap();
        assert_eq!(files(), whole);
        assert_eq!(numbers(&results.take(None, 0).unwrap()), [1]);
    }

    #[test]
    fn a_page_is_short_and_what_is_over_the_limit_or_unread_is_counted_as_lost() {
        let (base, results) = results();
        let long = "x".repeat(16 * 1024);
        for _ in 0..PAGE_MAX {
            results.add(&ended("alice", &long)).unwrap();
        }
        let page = results.take(None, 0).unwrap();
        assert!(page.more && page.runs.len() < PAGE_MAX);
        results.trim_to(KEPT_MAX, BYTES_MAX).unwrap();
        assert_eq!(results.take(None, 0).unwrap().lost, 0);
        results.trim_to(3, BYTES_MAX).unwrap();
        let folder = base.path().join("var/lib/keel-schedule/results");
        let broken = names(&Folder::of(base.path(), RESULTS).unwrap().unwrap()).unwrap();
        fs::write(folder.join(broken[1].file()), "half").unwrap();
        let page = results.take(None, 0).unwrap();
        assert_eq!((numbers(&page), page.lost), (vec![98, 100], 98));
        results.trim_to(3, 20 * 1024).unwrap();
        let page = results.take(None, 0).unwrap();
        assert_eq!(
            (numbers(&page), page.lost, page.more),
            (vec![100], 99, false)
        );
    }
}
