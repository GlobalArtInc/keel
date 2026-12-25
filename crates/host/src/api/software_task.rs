use keel_sdk::TaskHandle;
use keel_sdk::prelude::*;

use super::Host;

pub async fn follow_software(task: &TaskHandle, host: &Host<'_>, job: &str) -> Result<()> {
    let _ = (task, host, job);
    Ok(())
}
