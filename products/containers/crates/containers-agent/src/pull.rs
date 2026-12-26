use std::ops::ControlFlow;
use std::time::Duration;

use keel_containers_engine::{Ending, Progress, RegistryAuth};
use keel_containers_rules::gate::{self, EngineOperation};
use keel_containers_rules::images;
use keel_containers_rules::names::{ImageRef, Name, OperationId, Text};
use serde::{Deserialize, Serialize};

use crate::changes::kind;
use crate::images::digest;
use crate::keys::Mark;
use crate::operations::Done;
use crate::refused::Refused;
use crate::secrets::Secrets;
use crate::server::{CHANGING, READING, Server};

const PULL_FOR: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    pub username: String,
    pub password: Text,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImagePull {
    pub op: OperationId,
    pub reference: ImageRef,
    pub credentials: Option<Credentials>,
}

impl Server {
    pub fn image_pull(
        &self,
        request: &ImagePull,
        on_progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Done, Refused> {
        let args = self.args(request)?;
        let kind = kind("image.pull")?;
        self.led(&request.op, &kind, &args, || {
            self.pull(request, &kind, &args, on_progress)
        })
    }

    fn pull(
        &self,
        request: &ImagePull,
        kind: &Name,
        args: &Mark,
        on_progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Done, Refused> {
        let look = self.look()?;
        gate::allowed_on_engine(EngineOperation::ImagePull, &look.taint)?;
        let (client, info) = (&look.client, &look.info);
        let reference = &request.reference;
        let registry = reference.registry();
        let addresses = self
            .system
            .addresses_of(registry.host())
            .map_err(|message| {
                Refused::new("containers.failed.registry_address")
                    .with("registry", &registry)
                    .with("message", message)
            })?;
        if addresses.is_empty() {
            return Err(Refused::new("containers.failed.registry_address")
                .with("registry", &registry)
                .with("message", "no address"));
        }
        let Some(insecure) = &info.insecure_registries else {
            return Err(Refused::new("containers.failed.registries_unknown"));
        };
        let refusal = images::refusal(reference, &self.policy, &addresses)
            .or_else(|| images::without_tls(reference, insecure, &addresses));
        if let Some(refusal) = refusal {
            return Err(vec![refusal].into());
        }
        let least = self.policy.min_free();
        self.host.has_room_for_images(&look.storage(), least)?;
        self.begin(&request.op, kind, args)?;

        let credentials = request.credentials.as_ref();
        let secrets = credentials.map_or_else(Secrets::default, |credentials| {
            Secrets::default().and(credentials.password.as_str())
        });
        let auth = credentials.map(|credentials| {
            RegistryAuth::new(
                registry.as_str(),
                &credentials.username,
                credentials.password.as_str(),
            )
        });
        let pulled = client
            .images(CHANGING)
            .pull(reference.as_str(), auth.as_ref(), PULL_FOR, on_progress)
            .map_err(Refused::from)
            .and_then(|ending| match ending {
                Ending::Finished => Ok(()),
                Ending::Stopped => Err(Refused::new("containers.failed.interrupted")),
            })
            .and_then(|()| Ok(client.images(READING).inspect(reference.as_str())?))
            .and_then(|found| {
                Ok(Done {
                    image: Some(digest(reference, None, &found)?),
                    ..Done::default()
                })
            })
            .map_err(|refused| refused.hiding(&secrets));
        let guard = self.lock()?;
        self.finish(&guard, &request.op, pulled)
    }
}
