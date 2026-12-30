pub mod disk;
pub mod host;
pub mod image;
pub mod job;
pub mod machine;
pub mod net;
pub mod power;
pub mod seed;
pub mod set;

use keel::prelude::AgentOp;

use crate::Parts;

const CLASS: &str = "vm";

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    [
        host::operations(parts),
        machine::operations(parts),
        power::operations(parts),
        disk::operations(parts),
        seed::operations(parts),
        set::operations(parts),
        job::operations(parts),
        image::operations(parts),
        net::operations(parts),
    ]
    .into_iter()
    .flatten()
    .collect()
}
