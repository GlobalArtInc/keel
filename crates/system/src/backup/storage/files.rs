use keel_sdk::chrono::{DateTime, Utc};
use keel_storage::{Fault, Place, Step};
use tokio::sync::{Mutex, MutexGuard};

use super::probe::Reach;
use super::reason::Reason;

pub(super) const FILES: usize = 2;

static QUEUE: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Present {
    Kept,
    Replaced,
}

pub(super) struct Unlaid {
    step: Step,
    fault: Fault,
    pub touched: usize,
}

impl Unlaid {
    pub(super) fn reason(&self, place: &Place, now: DateTime<Utc>) -> Reason {
        Reason::of(self.step, &self.fault, place, now)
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
            touched: 0,
        }),
    }
}

pub(super) async fn lay(
    reach: &Reach,
    key_id: &str,
    file: &[u8],
    present: Present,
) -> Result<(), Unlaid> {
    for (touched, name) in names(key_id).iter().enumerate() {
        if present == Present::Kept {
            let size = reach.head(name).await.map_err(|fault| Unlaid {
                step: Step::Read,
                fault,
                touched,
            })?;
            if size == Some(file.len() as u64) {
                continue;
            }
        }
        reach.put(name, file).await.map_err(|fault| Unlaid {
            step: Step::Write,
            touched: touched + usize::from(is_unsure(&fault)),
            fault,
        })?;
    }
    Ok(())
}

pub(super) async fn put_back(
    reach: &Reach,
    key_id: &str,
    file: &[u8],
    touched: usize,
) -> Result<(), Fault> {
    let mut put = Ok(());
    for name in names(key_id).iter().take(touched) {
        put = put.and(reach.put(name, file).await);
    }
    put
}

fn is_unsure(fault: &Fault) -> bool {
    fault.is_passing() || *fault == Fault::NotStorage
}

fn names(key_id: &str) -> [String; FILES] {
    ["copy.age", "age"].map(|end| format!("v1/keys/{key_id}.{end}"))
}
