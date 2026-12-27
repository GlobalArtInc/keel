mod apart;
mod functions;
mod listed;
mod making;
mod row;
mod send;
mod shelf;
mod tend;
mod vault;

pub(crate) use apart::forget_account;
pub(crate) use functions::{delete, download, list, preview, run, take};
pub(crate) use tend::{come_home, interrupted, storages, tended, total, unknown};
pub(crate) use vault::Vault;

const SOURCE: &str = "hosting.backup.database";
const PROBLEM: &str = "hosting.backup.database.problem.unsent";
const MISSING: &str = "hosting.backup.database.error.id";
const NOT_THERE: &str = "hosting.backup.database.error.not_there";
const TAKE: &str = "hosting.backup.database.take";

fn class_of(server: &str) -> String {
    format!("{SOURCE}.{server}")
}
