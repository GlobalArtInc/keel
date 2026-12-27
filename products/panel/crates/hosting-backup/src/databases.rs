mod apart;
mod check;
mod due;
mod functions;
mod listed;
mod making;
mod now;
mod row;
mod rules;
mod send;
mod shelf;
mod start;
mod tend;
mod vault;

pub(crate) use apart::forget_account;
pub(crate) use check::check;
pub(crate) use due::{DUE, due};
pub(crate) use functions::{delete, download, list, preview, run, take};
pub(crate) use now::{Asked, RUN as RUN_RULE, ask, run as run_rule};
pub(crate) use rules::{edit, forget_servers, get, uses};
pub(crate) use tend::{come_home, interrupted, storages, tended, total, unknown};
pub(crate) use vault::Vault;

const SOURCE: &str = "hosting.backup.database";
const PROBLEM: &str = "hosting.backup.database.problem.unsent";
const UNREACHED: &str = "hosting.backup.database.problem.unreached";
const MISSING: &str = "hosting.backup.database.error.id";
const NOT_THERE: &str = "hosting.backup.database.error.not_there";
const TAKE: &str = "hosting.backup.database.take";
const NAME_MAX: usize = 63;
const NAMES_MAX: usize = 1000;

fn class_of(server: &str) -> String {
    format!("{SOURCE}.{server}")
}
