use keel_sdk::chrono::{DateTime, Utc};
use keel_storage::{Fault, Place, Step};
use tokio::sync::{Mutex, MutexGuard};

use super::check::state_after;
use super::probe::Reach;
use super::reason::Reason;

const FILES: usize = 2;

static QUEUE: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Present {
    Kept,
    Replaced,
}

pub(super) struct Unlaid {
    step: Step,
    fault: Fault,
    begun: usize,
}

impl Unlaid {
    pub(super) fn reason(&self, place: &Place, now: DateTime<Utc>) -> Reason {
        Reason::of(self.step, &self.fault, place, now)
    }

    pub(super) fn state(&self) -> &'static str {
        state_after(Some(&(self.step, self.fault.clone())))
    }
}

pub(super) async fn turn() -> MutexGuard<'static, ()> {
    QUEUE.lock().await
}

pub(super) async fn answers(reach: &Reach, key_id: &str) -> Result<(), Unlaid> {
    let [name, _] = names(key_id);
    match reach.head(&name).await {
        Ok(_) => Ok(()),
        Err(fault) => Err(Unlaid {
            step: Step::Read,
            fault,
            begun: 0,
        }),
    }
}

pub(super) async fn lay(
    reach: &Reach,
    key_id: &str,
    file: &[u8],
    present: Present,
) -> Result<(), Unlaid> {
    for (done, name) in names(key_id).iter().enumerate() {
        if present == Present::Kept {
            let size = reach.head(name).await.map_err(|fault| Unlaid {
                step: Step::Read,
                fault,
                begun: done,
            })?;
            if size == Some(file.len() as u64) {
                continue;
            }
        }
        reach.put(name, file).await.map_err(|fault| Unlaid {
            step: Step::Write,
            fault,
            begun: done + 1,
        })?;
    }
    Ok(())
}

pub(super) async fn put_back(
    reach: &Reach,
    key_id: &str,
    file: &[u8],
    unlaid: Option<&Unlaid>,
) -> Result<(), Fault> {
    let begun = unlaid.map_or(FILES, |unlaid| unlaid.begun);
    let mut put = Ok(());
    for (index, name) in names(key_id).iter().enumerate().take(begun).rev() {
        let was_refused =
            index + 1 == begun && unlaid.is_some_and(|unlaid| is_refusal(&unlaid.fault));
        match reach.put(name, file).await {
            Err(fault) if was_refused && is_refusal(&fault) => {
                tracing::warn!(key = key_id, error = %fault, "a key file was refused both ways");
            }
            back => put = put.and(back),
        }
    }
    put
}

fn is_refusal(fault: &Fault) -> bool {
    !fault.is_passing() && *fault != Fault::NotStorage
}

pub(super) fn names(key_id: &str) -> [String; FILES] {
    ["copy.age", "age"].map(|end| format!("v1/keys/{key_id}.{end}"))
}
