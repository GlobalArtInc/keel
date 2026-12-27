use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::system::Texts;
use keel_kube_client::{Cell, Error, Shape};

use crate::kinds::{OwnColumn, told};
use crate::object_list::{Around, Asked, Cells, Lines, Own, Tally, plain, table};
use crate::snapshots::Line;
use crate::{snapshot, workload};

const STATUS: &str = "status";
const PRINTED: &str = "Status";
const ACTIVE: &str = "active";
const TERMINATING: &str = "terminating";
const WORKLOADS_PLACE: usize = 1;

pub(crate) const COLUMNS: &[OwnColumn] =
    &[told(STATUS, Shape::Text), told("workloads", Shape::Number)];

pub(crate) struct Namespaces;

#[async_trait]
impl Own for Namespaces {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let found = table(asked).await?;
        let place = found.columns.iter().position(|sent| sent.name == PRINTED);
        let lines = found
            .rows
            .into_iter()
            .map(|row| {
                let status = match place.and_then(|place| row.cells.get(place)) {
                    Some(Some(Cell::Text(phase))) => state(phase),
                    _ => None,
                };
                Line {
                    pause_unread: false,
                    kind: asked.entry,
                    uid: row.uid,
                    name: row.name,
                    object: row.object,
                    namespace: None,
                    created_at: row.created_at,
                    cells: vec![status.map(|status| Cell::Text(status.to_owned())), None],
                }
            })
            .collect();
        Ok(Lines {
            lines,
            cut: found.cut,
            closed: found.closed,
        })
    }

    fn column(&self, own: &OwnColumn) -> Option<Column> {
        match own.key {
            STATUS => Some(
                Column::new(STATUS, ColumnType::Status)
                    .sortable()
                    .filter_options([ACTIVE, TERMINATING])
                    .map([(ACTIVE, Tone::Success), (TERMINATING, Tone::Warning)])
                    .beside(),
            ),
            _ => Some(plain(own)),
        }
    }

    fn search(&self) -> &'static [&'static str] {
        &[STATUS]
    }

    fn dress(&self, _: &mut Cells, _: &dyn Texts, _: &str) {}

    async fn tally(&self, around: Around<'_>) -> Result<Option<Tally>> {
        let row = around.gate.row();
        let Ok(reading) = around.gate.reading() else {
            return Ok(None);
        };
        let Some(among) = snapshot::counted(row, reading) else {
            return Ok(None);
        };
        let counted: Vec<(String, i64)> = workload::Entity::find()
            .select_only()
            .column(workload::Column::Namespace)
            .column_as(workload::Column::Id.count(), "count")
            .filter(workload::Column::ClusterId.eq(row.id.as_str()))
            .group_by(workload::Column::Namespace)
            .into_tuple()
            .all(around.db)
            .await?;
        let counts: BTreeMap<String, usize> = counted
            .into_iter()
            .filter_map(|(namespace, count)| Some((namespace, usize::try_from(count).ok()?)))
            .collect();
        Ok(Some(Tally {
            place: WORKLOADS_PLACE,
            counts,
            among,
        }))
    }
}

pub(crate) fn state(phase: &str) -> Option<&'static str> {
    match phase {
        "Active" => Some(ACTIVE),
        "Terminating" => Some(TERMINATING),
        _ => None,
    }
}
