mod apart;
mod functions;
mod listed;
mod making;
mod row;
mod send;
mod shelf;
mod tend;
mod vault;

pub(crate) use apart::{forget_accounts, forget_databases};
pub(crate) use functions::{delete, download, list, preview, run, take};
pub(crate) use tend::{come_home, interrupted, storages, tended};
pub(crate) use vault::Vault;

pub(crate) const DATABASE_DELETE: &str = "hosting.database.delete";
const SOURCE: &str = "hosting.backup.database";
const PROBLEM: &str = "hosting.backup.database.problem.unsent";
const MISSING: &str = "hosting.backup.database.error.id";
const NOT_THERE: &str = "hosting.backup.database.error.not_there";
const TAKE: &str = "hosting.backup.database.take";

fn class_of(server: &str) -> String {
    format!("{SOURCE}.{server}")
}
