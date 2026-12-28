mod apart;
mod check;
mod due;
mod fit;
mod functions;
mod listed;
mod look;
mod making;
mod named;
mod now;
mod record;
mod returned;
mod returning;
mod row;
mod rules;
mod screen;
mod send;
mod shelf;
mod start;
mod tend;
mod vault;
mod withdrawn;

pub(crate) use apart::forget_account;
pub(crate) use check::check;
pub(crate) use due::{DUE, due};
pub(crate) use fit::restore_preview;
pub(crate) use functions::{LIST, RUN, delete, download, list, preview, run, take};
pub(crate) use listed::{Copied, ICON, copied};
pub(crate) use look::Looks;
pub(crate) use now::{Asked, RUN as RUN_RULE, ask, run as run_rule};
pub(crate) use returning::{restore, restore_apply};
pub(crate) use rules::{EDIT as RULE_EDIT, edit, forget_servers, get, ruled, uses};
pub(crate) use screen::{rule_form, rule_options, rule_recompute, sized};
pub(crate) use shelf::held;
pub(crate) use tend::{come_home, interrupted, storages, tended, total, unknown};
pub(crate) use vault::Vault;
pub(crate) use withdrawn::{refuse_adopted, refuse_created};

pub(crate) const SOURCE: &str = "hosting.backup.database";
pub(crate) const SCOPE_SERVER: &str = "server";
pub(crate) const SCOPE_DATABASE: &str = "database";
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
