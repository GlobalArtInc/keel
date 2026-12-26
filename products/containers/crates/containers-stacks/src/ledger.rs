use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, ModelTrait, QuerySelect, Set};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::SecretCipher;
use keel_containers_core::api::{Reason, StackEnd, StackLedger, StackOutcome};

use crate::actions::{APPLY, REMOVE, RESTART, START, STOP};
use crate::entity::stack;
use crate::state::{RUNNING, STOPPED};
use crate::stored::{ERROR_STORED, Placed, Snapshot};

const LOST: &str = "containers.container.error.lost";

#[derive(Default)]
pub(crate) struct Ledger(OnceLock<Arc<dyn SecretCipher>>);

impl Ledger {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.0
            .set(ctx.require::<dyn SecretCipher>()?)
            .map_err(|_| KeelError::internal(ERROR_STORED))
    }

    fn opened(&self, sealed: Option<&str>) -> Result<Option<Snapshot>> {
        let opened = sealed.map(|sealed| Snapshot::opened(self.cipher()?, sealed));
        opened.transpose()
    }

    fn cipher(&self) -> Result<&dyn SecretCipher> {
        match self.0.get() {
            Some(cipher) => Ok(cipher.as_ref()),
            None => Err(KeelError::unavailable(ERROR_STORED)),
        }
    }

    fn applied(
        &self,
        row: &stack::Model,
        end: &StackEnd,
        next: &mut stack::ActiveModel,
    ) -> Result<()> {
        let applying = row.applying_sealed.as_deref();
        let new = self.opened(applying)?;
        let new = new.ok_or_else(|| KeelError::internal(ERROR_STORED))?;
        let former = self.opened(row.applied_sealed.as_deref())?;
        let (applied, expected) = written(new, former, end);
        let expected = i32::try_from(expected)
            .map_err(|error| KeelError::internal(ERROR_STORED).source(error))?;
        next.expected = Set(expected);
        next.applied_sealed = Set(Some(applied.sealed(self.cipher()?)?));
        Ok(())
    }

    fn removed(
        &self,
        row: &stack::Model,
        end: &StackEnd,
        next: &mut stack::ActiveModel,
    ) -> Result<()> {
        let Some(mut applied) = self.opened(row.applied_sealed.as_deref())? else {
            return Ok(());
        };
        for service in &end.removed {
            applied.services.remove(service);
        }
        next.applied_sealed = Set(Some(applied.sealed(self.cipher()?)?));
        Ok(())
    }
}

#[async_trait]
impl StackLedger for Ledger {
    async fn closed(&self, tx: &Db, end: &StackEnd) -> Result<()> {
        let function = end.function.as_str();
        let row = stack::Entity::find_by_id(end.stack.as_str())
            .lock_exclusive()
            .one(tx)
            .await?;
        let Some(row) = row else {
            tracing::warn!(
                stack = end.stack,
                function,
                "a stack is gone before the end of its operation"
            );
            return Ok(());
        };
        let is_done = end.outcome == StackOutcome::Done;
        if is_done && function == REMOVE {
            row.delete(tx).await?;
            return Ok(());
        }
        let mut next = stack::ActiveModel {
            id: Set(row.id.clone()),
            applying_sealed: Set(None),
            error: Set(if is_done {
                None
            } else {
                Some(reason_of(end, &row.name)?)
            }),
            ..Default::default()
        };
        let kept = match function {
            APPLY if is_done || end.touched => {
                next.state = Set(RUNNING.to_owned());
                self.applied(&row, end, &mut next)
            }
            START | RESTART if is_done => {
                next.state = Set(RUNNING.to_owned());
                Ok(())
            }
            STOP if is_done => {
                next.state = Set(STOPPED.to_owned());
                Ok(())
            }
            REMOVE if !end.removed.is_empty() => self.removed(&row, end, &mut next),
            _ => Ok(()),
        };
        if let Err(error) = kept {
            tracing::error!(
                stack = row.id,
                function,
                error = error.key(),
                "what was applied to a stack is not written down"
            );
        }
        next.update(tx).await?;
        Ok(())
    }
}

fn reason_of(end: &StackEnd, name: &str) -> Result<String> {
    let reason = end.reason.clone().unwrap_or_else(|| Reason {
        key: LOST.to_owned(),
        params: Map::from_iter([("name".to_owned(), json!(name))]),
    });
    Ok(serde_json::to_string(&reason)?)
}

fn written(new: Snapshot, former: Option<Snapshot>, end: &StackEnd) -> (Snapshot, usize) {
    let wanted: Vec<String> = new.services.keys().cloned().collect();
    let applied = if end.outcome == StackOutcome::Done {
        whole(new, former, end)
    } else {
        partly(new, former, end)
    };
    let expected: BTreeSet<&String> = applied.services.keys().chain(&wanted).collect();
    let expected = expected.len();
    (applied, expected)
}

fn whole(mut new: Snapshot, former: Option<Snapshot>, end: &StackEnd) -> Snapshot {
    let mut former = former.map(|former| former.services).unwrap_or_default();
    for (service, placed) in &mut new.services {
        let kept = || former.remove(service).and_then(|former| former.engine_id);
        placed.engine_id = end.made.get(service).cloned().or_else(kept);
    }
    new.services.retain(|_, placed| placed.engine_id.is_some());
    new
}

fn partly(mut new: Snapshot, former: Option<Snapshot>, end: &StackEnd) -> Snapshot {
    let mut wanted: BTreeMap<String, Placed> = mem::take(&mut new.services);
    let mut applied = former.unwrap_or(new);
    for (service, id) in &end.made {
        if let Some(mut placed) = wanted.remove(service) {
            placed.engine_id = Some(id.clone());
            applied.services.insert(service.clone(), placed);
        }
    }
    for (service, wanted) in wanted {
        if let Some(placed) = applied.services.get_mut(&service) {
            placed.is_in_doubt |= placed.mark != wanted.mark;
        }
    }
    for service in &end.removed {
        applied.services.remove(service);
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(services: &[(&str, &str, Option<&str>)]) -> Snapshot {
        let services = services.iter().map(|(service, mark, engine_id)| {
            let placed = Placed {
                mark: (*mark).to_owned(),
                engine_id: engine_id.map(str::to_owned),
                is_in_doubt: false,
            };
            ((*service).to_owned(), placed)
        });
        Snapshot {
            file: String::new(),
            variables: Vec::new(),
            files: Vec::new(),
            services: services.collect(),
        }
    }

    fn end_of(outcome: StackOutcome, made: &[(&str, &str)]) -> StackEnd {
        let made = made.iter();
        StackEnd {
            stack: "1".to_owned(),
            function: APPLY.to_owned(),
            outcome,
            reason: None,
            made: made
                .map(|(service, id)| ((*service).to_owned(), (*id).to_owned()))
                .collect(),
            removed: Vec::new(),
            touched: true,
        }
    }

    #[test]
    fn after_a_failure_what_stayed_is_expected_beside_what_was_asked_for() {
        let made: [(&str, &str); 2] = [("a", "d"), ("c", "e")];
        for (outcome, made, wanted) in [
            (StackOutcome::Failed, &made[..0], 3),
            (StackOutcome::Done, &made[..], 2),
        ] {
            let former = snapshot(&[("a", "one", Some("a")), ("b", "one", Some("b"))]);
            let new = snapshot(&[("a", "two", None), ("c", "one", None)]);
            let (_, expected) = written(new, Some(former), &end_of(outcome, made));
            assert_eq!(expected, wanted);
        }
    }

    #[test]
    fn a_service_the_last_apply_did_not_finish_is_in_doubt() {
        let former = snapshot(&[
            ("db", "one", Some("a")),
            ("job", "one", Some("b")),
            ("web", "one", Some("c")),
        ]);
        let new = snapshot(&[
            ("api", "one", None),
            ("db", "one", None),
            ("job", "two", None),
            ("web", "two", None),
        ]);
        let end = end_of(StackOutcome::Lost, &[("job", "d")]);
        let applied = partly(new, Some(former), &end);
        let services = applied.services.iter();
        let services: Vec<_> = services
            .map(|(service, placed)| {
                let engine_id = placed.engine_id.as_deref();
                (
                    service.as_str(),
                    placed.mark.as_str(),
                    engine_id,
                    placed.is_in_doubt,
                )
            })
            .collect();
        assert_eq!(
            services,
            [
                ("db", "one", Some("a"), false),
                ("job", "two", Some("d"), false),
                ("web", "one", Some("c"), true),
            ]
        );
    }
}
