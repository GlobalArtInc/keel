use std::collections::BTreeMap;

use keel_containers_engine::{Error as EngineError, Image, Inspect};
use keel_containers_rules::gate::{self, EngineOperation};
use keel_containers_rules::names::{Digest, ImageRef, OperationId};
use keel_containers_rules::spec;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::changes::gone;
use crate::look::Look;
use crate::operations::Done;
use crate::refused::Refused;
use crate::server::{CHANGING, READING, Server};

const OFFICIAL: &str = "docker.io/library/";
const DEFAULT_REGISTRY: &str = "docker.io/";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRemove {
    pub op: OperationId,
    pub id: String,
}

pub(crate) struct Found {
    pub(crate) digest: Digest,
    pub(crate) user: String,
    pub(crate) labels: BTreeMap<String, String>,
    pub(crate) volumes: Vec<String>,
}

impl Server {
    pub fn image_remove(&self, request: &ImageRemove) -> Result<Done, Refused> {
        if Digest::new(&request.id).is_err() {
            return Err(Refused::new("containers.failed.image_id").with("id", &request.id));
        }
        self.once("image.remove", &request.op, request, |held, is_repeated| {
            let look = &held.look;
            let images = look.client.images(CHANGING);
            let found = match images.inspect(&request.id) {
                Ok(found) => found.typed,
                Err(EngineError::NotFound { .. }) if is_repeated => return Ok(Done::default()),
                Err(error) => return Err(error.into()),
            };
            let used_by = look
                .containers
                .iter()
                .find(|one| one.inspect.typed.image_id == found.id);
            let is_kept = |digest: &Digest| {
                let ending = format!("@{digest}");
                found.repo_digests.iter().any(|one| one.ends_with(&ending))
            };
            let kept_for = look
                .records
                .iter()
                .flat_map(|entry| entry.container.all_made())
                .find(|made| is_kept(&made.image));
            let wanted = EngineOperation::ImageRemove {
                used_by: used_by.map(|one| one.seen.name.as_str()),
                kept_for: kept_for.map(|made| made.spec.name.as_str()),
            };
            gate::allowed_on_engine(wanted, &look.taint)?;
            for tag in &found.repo_tags {
                gone(images.remove(tag))?;
            }
            gone(images.remove(&found.id))?;
            Ok(Done::default())
        })
    }

    pub(crate) fn image(&self, look: &Look, image: &spec::Image) -> Result<Found, Refused> {
        let asked = image.digest.clone().or(image.reference.digest());
        let name = match &asked {
            Some(digest) => image.reference.pinned(digest),
            None => image.reference.to_string(),
        };
        let found = match look.client.images(READING).inspect(&name) {
            Ok(found) => found,
            Err(EngineError::NotFound { .. }) => {
                return Err(Refused::new("containers.failed.no_image").with("image", name));
            }
            Err(error) => return Err(error.into()),
        };
        let volumes = found
            .raw
            .pointer("/Config/Volumes")
            .and_then(Value::as_object);
        Ok(Found {
            digest: digest(&image.reference, asked, &found)?,
            volumes: volumes
                .map(|volumes| volumes.keys().cloned().collect())
                .unwrap_or_default(),
            user: found.typed.config.user,
            labels: found.typed.config.labels,
        })
    }
}

pub(crate) fn digest(
    reference: &ImageRef,
    asked: Option<Digest>,
    found: &Inspect<Image>,
) -> Result<Digest, Refused> {
    if let Some(digest) = asked.or(reference.digest()) {
        return Ok(digest);
    }
    let wanted = reference.repository();
    let known = found.typed.repo_digests.iter().find_map(|one| {
        let (repository, digest) = one.split_once('@')?;
        (full(repository) == wanted).then_some(digest)
    });
    known
        .and_then(|digest| Digest::new(digest).ok())
        .ok_or_else(|| Refused::new("containers.failed.no_digest").with("image", reference))
}

fn full(repository: &str) -> String {
    match repository.split_once('/') {
        None => format!("{OFFICIAL}{repository}"),
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => {
            repository.to_owned()
        }
        Some(_) => format!("{DEFAULT_REGISTRY}{repository}"),
    }
}

#[cfg(test)]
mod tests {
    use super::full;

    #[test]
    fn a_short_repository_stands_for_the_same_one_in_full() {
        for (short, whole) in [
            ("nginx", "docker.io/library/nginx"),
            ("grafana/grafana", "docker.io/grafana/grafana"),
            ("mirror.gcr.io/library/nginx", "mirror.gcr.io/library/nginx"),
            ("localhost:5000/a", "localhost:5000/a"),
        ] {
            assert_eq!(full(short), whole);
        }
    }
}
