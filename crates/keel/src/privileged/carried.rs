use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use keel_kernel::Config;
use tokio::process::Command;
use tokio::time::timeout;

use crate::error::describe;
use crate::products::NOT_CARRIED;
use crate::step_down;

const LIMIT: Duration = Duration::from_secs(30);
const ID_LIMIT: usize = 64;

pub(super) async fn lacking(binary: &Path, config: &Path) -> Result<Vec<String>, String> {
    let settings = Config::load(config).map_err(|error| describe(&error))?;
    let account = step_down::account(&settings.socket, Some(&settings.data_dir))
        .map_err(|error| describe(&error))?;
    let mut command = Command::new(binary);
    command
        .arg("--config")
        .arg(config)
        .args(["product", "list"])
        .current_dir("/")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(account) = account {
        command.uid(account.uid.as_raw()).gid(account.gid.as_raw());
    }
    let output = timeout(LIMIT, command.output())
        .await
        .map_err(|_| format!("{} did not answer within {LIMIT:?}", binary.display()))?
        .map_err(|error| format!("{}: {error}", binary.display()))?;
    if !output.status.success() {
        return Err(format!("{} ended with {}", binary.display(), output.status));
    }
    named(&String::from_utf8_lossy(&output.stdout))
}

fn named(listed: &str) -> Result<Vec<String>, String> {
    listed
        .lines()
        .filter_map(|line| line.strip_suffix(NOT_CARRIED)?.strip_suffix("\tenabled\t"))
        .map(|id| {
            let is_id = !id.is_empty()
                && id.len() <= ID_LIMIT
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
            is_id
                .then(|| id.to_owned())
                .ok_or_else(|| "it listed a product whose name is not one".to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::products::ProductState;

    #[test]
    fn a_product_that_is_enabled_and_not_carried_is_read_from_the_list_of_products() {
        let line = |id: &str, version, enabled| {
            let state = ProductState {
                id: id.to_owned(),
                version,
                enabled,
            };
            format!("{state}\n")
        };
        let listed = line("dns", Some("0.1.0"), true) + &line("vm", None, true);
        assert_eq!(named(&listed), Ok(vec!["vm".to_owned()]));
        assert_eq!(named(&line("dns", Some("0.1.0"), true)), Ok(Vec::new()));
        assert!(named(&line("\u{1b}[2J", None, true)).is_err());
    }
}
