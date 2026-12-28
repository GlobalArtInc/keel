use std::sync::Arc;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement};
use keel_sdk::serde_json::json;
use keel_sdk::{Db, Result};

use super::RETURNS_WITHIN;
use super::api::Doubt;
use super::config::SECTION;
use super::nodes::Registry;
use super::sessions::Presence;
use crate::notify::api::{ProblemSource, Raise, Severity};

pub const PROBLEM_NODES: &str = "cluster.nodes";
pub const PROBLEM_UNREACHABLE: &str = "cluster.node.unreachable";
pub const PROBLEM_COPIED: &str = "cluster.node.copied";
pub const PROBLEM_RESTORED: &str = "cluster.node.restored";
pub const PROBLEM_CLOCK: &str = "cluster.node.clock";
pub const PROBLEM_POLICY: &str = "cluster.agent.policy";

const APART_MS: u64 = 30_000;
const NAMED: usize = 20;
const NODES: &str = "SELECT node.id, node.name, node.doubt, \
    node.mode = 'maintenance' AND COALESCE(node.mode_until > $1, true) AS excused, \
    COALESCE(link.lost_at, link.seen_at, node.approved_at) AS since, \
    link.clock_ms, link.facts_json->>'policyError' AS policy \
    FROM cluster_node node LEFT JOIN cluster_link link ON link.node_id = node.id \
    WHERE node.kind = 'remote' AND node.removed_at IS NULL AND node.approved_at IS NOT NULL \
    AND node.state IN ('active', 'pending') ORDER BY node.name, node.id";

struct Watched {
    id: String,
    name: String,
    doubt: Option<Doubt>,
    is_excused: bool,
    is_here: bool,
    since: DateTime<Utc>,
    clock_ms: Option<i64>,
    policy: Option<String>,
}

pub(super) fn nodes(registry: &Arc<Registry>) -> ProblemSource {
    let registry = registry.clone();
    ProblemSource::new(PROBLEM_NODES, move |db| {
        let registry = registry.clone();
        async move { polled(&db, &registry).await }
    })
}

async fn polled(db: &Db, registry: &Registry) -> Result<Vec<Raise>> {
    let (now, started) = (registry.now()?, registry.started_at()?);
    let asked = Statement::from_sql_and_values(DbBackend::Postgres, NODES, [now.into()]);
    let rows = db.query_all(asked).await?;
    let watched: Vec<Watched> = rows
        .iter()
        .map(|row| watched(row, registry))
        .collect::<Result<_>>()?;
    raised(&watched, started, now)
}

fn watched(row: &QueryResult, registry: &Registry) -> Result<Watched> {
    let id: String = row.try_get("", "id")?;
    let doubt: Option<String> = row.try_get("", "doubt")?;
    let presence = registry.sessions().presence(&id);
    Ok(Watched {
        is_here: matches!(presence, Presence::Here { .. }),
        id,
        name: row.try_get("", "name")?,
        doubt: doubt.as_deref().map(str::parse).transpose()?,
        is_excused: row.try_get("", "excused")?,
        since: row.try_get("", "since")?,
        clock_ms: row.try_get("", "clock_ms")?,
        policy: row.try_get("", "policy")?,
    })
}

fn raised(nodes: &[Watched], started: DateTime<Utc>, now: DateTime<Utc>) -> Result<Vec<Raise>> {
    let silent: Vec<&Watched> = nodes
        .iter()
        .filter(|node| !node.is_here && !node.is_excused)
        .filter(|node| now - node.since.max(started) >= RETURNS_WITHIN)
        .collect();
    let mut raised = if silent.len() >= 2 && silent.len() * 2 >= nodes.len() {
        vec![unreachable(SECTION, &silent)?]
    } else {
        let alone = silent.iter().map(|node| unreachable(&node.id, &[*node]));
        alone.collect::<Result<_>>()?
    };
    for node in nodes {
        raised.extend(node.own()?);
    }
    Ok(raised)
}

fn unreachable(subject: &str, silent: &[&Watched]) -> Result<Raise> {
    let mut names: Vec<&str> = silent.iter().map(|node| node.name.as_str()).collect();
    let more = names.len().saturating_sub(NAMED);
    names.truncate(NAMED);
    let mut listed = names.join(", ");
    if more > 0 {
        listed.push_str(&format!(" (+{more})"));
    }
    Raise::new(PROBLEM_UNREACHABLE, subject, Severity::Critical)
        .params(json!({ "count": silent.len(), "nodes": listed }))
}

impl Watched {
    fn own(&self) -> Result<Vec<Raise>> {
        let raise = |key: &str, severity| Raise::new(key, &self.id, severity);
        let mut raised = Vec::new();
        match self.doubt {
            Some(Doubt::Copied) => raised.push(
                raise(PROBLEM_COPIED, Severity::Critical).params(json!({ "name": self.name }))?,
            ),
            Some(Doubt::Restored) => raised.push(
                raise(PROBLEM_RESTORED, Severity::Warning).params(json!({ "name": self.name }))?,
            ),
            None => {}
        }
        if !self.is_here {
            return Ok(raised);
        }
        if let Some(apart) = self.clock_ms.map(i64::unsigned_abs)
            && apart > APART_MS
        {
            let params = json!({ "name": self.name, "seconds": apart / 1000 });
            raised.push(raise(PROBLEM_CLOCK, Severity::Warning).params(params)?);
        }
        if let Some(reason) = &self.policy {
            let params = json!({ "name": self.name, "reason": reason });
            raised.push(raise(PROBLEM_POLICY, Severity::Critical).params(params)?);
        }
        Ok(raised)
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::chrono::TimeDelta;

    use super::*;

    fn told(change: impl Fn(&mut [Watched; 3])) -> Vec<String> {
        let started = DateTime::<Utc>::UNIX_EPOCH;
        let mut nodes = ["alpha", "beta", "gamma"].map(|name| Watched {
            id: format!("01{name}"),
            name: name.to_owned(),
            doubt: None,
            is_excused: false,
            is_here: true,
            since: started,
            clock_ms: Some(-30_000),
            policy: None,
        });
        change(&mut nodes);
        raised(&nodes, started, started + TimeDelta::minutes(10))
            .unwrap()
            .into_iter()
            .map(|raise| {
                let key = raise.key.trim_start_matches("cluster.");
                format!("{key} {} {}", raise.subject, raise.params)
            })
            .collect()
    }

    fn gone(nodes: &mut [Watched]) {
        for node in nodes {
            node.is_here = false;
        }
    }

    #[test]
    fn a_silent_node_is_a_problem_of_its_own_and_half_of_them_are_one() {
        assert!(told(|_| {}).is_empty());
        assert_eq!(
            told(|nodes| gone(&mut nodes[1..2])),
            [r#"node.unreachable 01beta {"count":1,"nodes":"beta"}"#]
        );
        assert_eq!(
            told(|nodes| gone(&mut nodes[..2])),
            [r#"node.unreachable cluster {"count":2,"nodes":"alpha, beta"}"#]
        );
        assert_eq!(
            told(|nodes| {
                gone(&mut nodes[..2]);
                nodes[0].is_excused = true;
            }),
            [r#"node.unreachable 01beta {"count":1,"nodes":"beta"}"#]
        );
        let within = |nodes: &mut [Watched; 3]| {
            gone(&mut nodes[..1]);
            nodes[0].since += TimeDelta::seconds(9 * 60 + 1);
        };
        assert!(told(within).is_empty());
    }

    #[test]
    fn what_a_node_says_is_a_problem_only_while_it_is_here_and_a_doubt_always() {
        let odd = |nodes: &mut [Watched; 3]| {
            nodes[0].clock_ms = Some(-30_001);
            nodes[0].policy = Some("no such file".to_owned());
            nodes[1].doubt = Some(Doubt::Copied);
            nodes[2].doubt = Some(Doubt::Restored);
        };
        let doubts = [
            r#"node.copied 01beta {"name":"beta"}"#,
            r#"node.restored 01gamma {"name":"gamma"}"#,
        ];
        let said = [
            r#"node.clock 01alpha {"name":"alpha","seconds":30}"#,
            r#"agent.policy 01alpha {"name":"alpha","reason":"no such file"}"#,
        ];
        assert_eq!(told(odd), [said, doubts].concat());
        let away = |nodes: &mut [Watched; 3]| {
            odd(nodes);
            nodes[0].is_here = false;
            nodes[0].is_excused = true;
        };
        assert_eq!(told(away), doubts);
    }
}
