use std::slice;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::sea_query::{Condition, Expr};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use crate::actions::REMOVE;
use crate::api::{HostPort, Subject};
use crate::busy::{self, container_in, is_about, of_container};
use crate::entity::{container, operation};
use crate::offers::OWN;
use crate::operation::State;
use crate::page::{found, ports_there, recorded_ports};

const ENDED: [State; 4] = [State::Done, State::Failed, State::Lost, State::Cancelled];

struct Deeds {
    underway: Vec<operation::Model>,
    ended: Vec<operation::Model>,
}

pub async fn subject<P>(call: &Call<P>, id: &str) -> Result<Subject> {
    let row = found(call.db(), id).await?;
    let deeds = Deeds::on(call, slice::from_ref(&row)).await?;
    Ok(deeds.told(row))
}

pub async fn subject_named<P>(call: &Call<P>, server: &str, name: &str) -> Result<Option<Subject>> {
    Ok(subjects_named(call, server, &[name]).await?.pop())
}

pub async fn subjects_named<P>(
    call: &Call<P>,
    server: &str,
    names: &[&str],
) -> Result<Vec<Subject>> {
    let rows = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .filter(container::Column::Name.is_in(names.iter().copied()))
        .all(call.db())
        .await?;
    let deeds = Deeds::on(call, &rows).await?;
    Ok(rows.into_iter().map(|row| deeds.told(row)).collect())
}

pub async fn subjects_in<P>(call: &Call<P>, server: &str, project: &str) -> Result<Vec<Subject>> {
    let is_known = Condition::any()
        .add(container::Column::Kind.eq(OWN))
        .add(container::Column::Number.is_not_null());
    let rows = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .filter(container::Column::Project.eq(project))
        .filter(is_known)
        .order_by_asc(container::Column::Name)
        .all(call.db())
        .await?;
    let deeds = Deeds::on(call, &rows).await?;
    Ok(rows.into_iter().map(|row| deeds.told(row)).collect())
}

pub async fn ports_beside(db: &Db, server: &str, container: &str) -> Result<Vec<HostPort>> {
    let others = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .filter(container::Column::Name.ne(container))
        .filter(container::Column::Running.eq(true))
        .all(db)
        .await?;
    let mut ports = Vec::new();
    for row in &others {
        ports.extend(ports_there(row)?);
    }
    Ok(ports)
}

impl Deeds {
    async fn on<P>(call: &Call<P>, rows: &[container::Model]) -> Result<Self> {
        let own: Vec<String> = rows.iter().flat_map(of_container).collect();
        let is_first = operation::Column::Object.is_in(own.iter().map(String::as_str));
        let is_about_one = own
            .iter()
            .map(|object| Expr::col(operation::Column::Also).contains(json!([object])))
            .fold(Condition::any().add(is_first), Condition::add);
        let mut ended = operation::Entity::find()
            .filter(operation::Column::State.is_in(ENDED.map(State::as_str)))
            .filter(is_about_one);
        if let Some(Some(since)) = rows.iter().map(|row| row.seen_at).min() {
            ended = ended.filter(operation::Column::UpdatedAt.gte(since));
        }
        Ok(Self {
            underway: busy::underway(call).await?,
            ended: ended.all(call.db()).await?,
        })
    }

    fn told(&self, row: container::Model) -> Subject {
        let underway: Vec<&operation::Model> = self
            .underway
            .iter()
            .filter(|one| is_about(one, &row))
            .collect();
        let unseen: Vec<&operation::Model> = self
            .ended
            .iter()
            .filter(|one| is_about(one, &row))
            .filter(|one| row.seen_at.is_none_or(|seen| seen <= one.updated_at))
            .collect();
        let is_done = |one: &operation::Model| one.state == State::Done.as_str();
        let is_removal = |one: &operation::Model| {
            one.function == REMOVE && container_in(one) == Some(row.id.as_str())
        };
        let is_leaving = underway.iter().any(|one| is_removal(one))
            || unseen.iter().any(|one| is_removal(one) && is_done(one));
        let is_busy = !underway.is_empty() || unseen.iter().any(|one| !is_done(one));
        let is_own = row.kind == OWN;
        Subject {
            is_own,
            is_changed: !is_own && row.number.is_some(),
            is_leaving,
            is_busy,
            is_running: row.running,
            ports: recorded_ports(&row)
                .into_iter()
                .map(|port| HostPort {
                    address: port.address,
                    server_port: port.server_port,
                    container_port: port.container_port,
                })
                .collect(),
            id: row.id,
            server: row.server_id,
            name: row.name,
        }
    }
}
