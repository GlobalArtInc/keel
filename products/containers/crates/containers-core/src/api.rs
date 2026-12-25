use std::collections::HashMap;

use keel::prelude::*;

#[async_trait]
pub trait Projects: Send + Sync {
    async fn containers(
        &self,
        db: &Db,
        servers: &[String],
    ) -> Result<HashMap<(String, String), u64>>;
}
