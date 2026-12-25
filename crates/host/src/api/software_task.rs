use std::time::Duration;

use keel_sdk::TaskHandle;
use keel_sdk::prelude::*;

use super::{Host, SoftwarePhase};
use crate::frame::failure;

const EVERY: Duration = Duration::from_millis(200);
const INTERRUPTED: &str = "host.error.interrupted";

pub async fn follow_software(task: &TaskHandle, host: &Host<'_>, job: &str) -> Result<()> {
    let mut from = 0;
    loop {
        let progress = host.software().progress(job, from).await?;
        from = progress.log.next;
        for line in &progress.log.lines {
            task.log(line).await?;
        }
        if progress.log.more {
            continue;
        }
        match progress.state {
            SoftwarePhase::Done => return Ok(()),
            SoftwarePhase::Failed | SoftwarePhase::Interrupted => {
                return Err(match progress.error {
                    Some(error) => failure(&error.key, error.detail),
                    None => failure(INTERRUPTED, job),
                });
            }
            SoftwarePhase::Running if task.is_cancelled() => return Err(task.cancelled()),
            SoftwarePhase::Running => tokio::time::sleep(EVERY).await,
        }
    }
}
