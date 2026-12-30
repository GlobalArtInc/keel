use std::slice;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio::time::Instant;
use keel::types::ErrorCode;

use crate::advance::{Asked, Move, Unneeded};
use crate::entity::{Options, Own, app};
use crate::machine::{Image, Volume, images};
use crate::run::{STOPPED, Work};
use crate::undo::left;
use crate::view::NOT_FOUND;

const REMOVAL_FAILED: &str = "containers.app.error.removal";
const LET_GO: Duration = Duration::from_secs(10);

impl Work<'_> {
    pub(crate) async fn remove(&self, row: &app::Model) -> Result<()> {
        let options = Options::of(row)?;
        let takes_data = options.removal.is_some_and(|removal| removal.data);
        if !self.cleared(row, &options, takes_data).await? {
            return Ok(());
        }
        match options.images.first() {
            Some(image) if takes_data => self.unpull(row, image).await,
            _ => self.advance(Move::Leave).await,
        }
    }

    pub(crate) async fn cleared(
        &self,
        row: &app::Model,
        options: &Options,
        takes_data: bool,
    ) -> Result<bool> {
        if let Some(stack) = &row.stack_id {
            self.unstack(options, stack).await?;
            return Ok(false);
        }
        match options.volumes.first() {
            Some(own) if takes_data => {
                self.unmake(row, options, own).await?;
                Ok(false)
            }
            _ => Ok(true),
        }
    }

    async fn unstack(&self, options: &Options, stack: &str) -> Result<()> {
        for task in [options.ordered, options.errand].into_iter().flatten() {
            self.ended(task).await?;
        }
        let stack = match self.settled(stack).await {
            Err(error) if error.key() == NOT_FOUND => return self.advance(Move::Forget).await,
            answer => answer?,
        };
        if options.errand.is_none() {
            return self.advance(Move::Unstack).await;
        }
        Err(match stack.error {
            Some(why) => KeelError::conflict(REMOVAL_FAILED).param("why", why),
            None => KeelError::conflict(STOPPED),
        })
    }

    async fn unmake(&self, row: &app::Model, options: &Options, own: &Own) -> Result<()> {
        for task in [Some(own.task), options.errand].into_iter().flatten() {
            self.ended(task).await?;
        }
        let until = Instant::now() + LET_GO;
        loop {
            let seen = self.volumes().await?;
            let Some(volume) = seen.iter().find(|one| own.is_among(slice::from_ref(*one))) else {
                if seen.iter().any(|one| one.name == own.name) {
                    tracing::warn!(
                        app = row.id,
                        volume = own.name,
                        "a volume is not the one this installation made, it is left as it is"
                    );
                }
                let gone = Volume {
                    name: own.name.clone(),
                    created: String::new(),
                    is_ours: false,
                };
                return self.on_volume(Move::Pass, gone).await;
            };
            if options.errand.is_some() {
                return Err(left(&own.name));
            }
            match self.on_volume(Move::Unmake, volume.clone()).await {
                Err(error) if error.code() == ErrorCode::Conflict && Instant::now() < until => {
                    self.rest().await?;
                }
                answer => return answer,
            }
        }
    }

    async fn unpull(&self, row: &app::Model, reference: &str) -> Result<()> {
        let digest = reference.split_once('@').map(|(_, digest)| digest);
        let mut tries = 1;
        let seen = loop {
            if let Some(seen) = self.seen(images(self.call).await, &mut tries).await? {
                break seen;
            }
        };
        let is_free =
            |one: &Image| one.used_by.is_empty() && digest.is_some_and(|digest| one.is_of(digest));
        let image = |names: Vec<String>, size: i64, to: Move| Asked {
            image: Some(Unneeded {
                reference: reference.to_owned(),
                names,
                size,
            }),
            ..self.asked(to)
        };
        let Some(free) = seen.into_iter().find(is_free) else {
            return self.take(image(Vec::new(), 0, Move::Skip)).await;
        };
        let until = Instant::now() + LET_GO;
        loop {
            let asked = image(free.names(), free.size, Move::Unpull);
            match self.take(asked).await {
                Err(error) if error.code() == ErrorCode::Conflict => {
                    if Instant::now() < until {
                        self.rest().await?;
                        continue;
                    }
                    tracing::warn!(app = row.id, image = reference, %error, "an image is left on the server");
                    return self.take(image(Vec::new(), 0, Move::Skip)).await;
                }
                answer => return answer,
            }
        }
    }
}
