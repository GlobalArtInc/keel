use keel::prelude::{Id, KeelError};
use keel::sdk::Owned;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;

use crate::state::State;

pub(crate) const ROW: &str = "vm.machine.error.row";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "vm_machine")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub instance: String,
    pub account_id: String,
    pub name: String,
    pub cluster_id: String,
    pub node_id: String,
    pub image_id: Option<String>,
    pub image_name: Option<String>,
    pub epoch: i64,
    pub spec_rev: i64,
    pub vcpu: i32,
    pub memory_mib: i64,
    pub cpu_level: String,
    pub firmware: String,
    pub machine_type: Option<String>,
    pub snapshot_max: Option<i32>,
    pub want: String,
    pub state: String,
    pub seen_rev: Option<i64>,
    pub seen_epoch: Option<i64>,
    pub seen_boot: Option<String>,
    pub off_seen_at: Option<DateTimeUtc>,
    pub tried_boot: Option<String>,
    pub restart_needed: bool,
    pub protected: bool,
    pub hold: bool,
    pub held_by_account: bool,
    pub seed_sealed: bool,
    pub started_at: Option<DateTimeUtc>,
    pub seal_task_id: Option<String>,
    pub seal_asked_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub deleted_at: Option<DateTimeUtc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Owned for Entity {
    fn account_column() -> Self::Column {
        Column::AccountId
    }
}

impl Model {
    pub(crate) fn shown(&self) -> keel::sdk::Result<State> {
        if self.hold {
            return Ok(State::Suspended);
        }
        State::from_name(&self.state).ok_or_else(|| self.unreadable("state"))
    }

    pub(crate) fn is_meant_to_run(&self) -> bool {
        self.want == State::Running.as_str()
    }

    pub(crate) fn is_left_off(&self) -> bool {
        self.state == State::Stopped.as_str() && self.is_meant_to_run()
    }

    pub(crate) fn number(&self) -> keel::sdk::Result<Id> {
        self.id.parse().map_err(|_| self.unreadable("id"))
    }

    pub(crate) fn node(&self) -> keel::sdk::Result<Id> {
        self.node_id.parse().map_err(|_| self.unreadable("node"))
    }

    pub(crate) fn unreadable(&self, member: &str) -> KeelError {
        KeelError::internal(ROW)
            .param("id", self.id.as_str())
            .param("member", member)
    }
}
