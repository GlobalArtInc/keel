use std::collections::BTreeMap;

const FLUX_KUSTOMIZATION: &str = "kustomize.toolkit.fluxcd.io";
const FLUX_RELEASE: &str = "helm.toolkit.fluxcd.io";
const ARGO_TRACKING: &str = "argocd.argoproj.io/tracking-id";
const IMAGE_UPDATER: &str = "keel.sh/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    FluxKustomization,
    FluxRelease,
    ArgoApplication,
}

impl Tool {
    pub fn manager(self) -> &'static str {
        match self {
            Self::FluxKustomization | Self::FluxRelease => "flux",
            Self::ArgoApplication => "argo",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub tool: Tool,
    pub name: String,
    pub namespace: Option<String>,
}

pub fn of(
    labels: &BTreeMap<String, String>,
    annotations: &BTreeMap<String, String>,
) -> Option<Owner> {
    flux(labels, FLUX_KUSTOMIZATION, Tool::FluxKustomization)
        .or_else(|| flux(labels, FLUX_RELEASE, Tool::FluxRelease))
        .or_else(|| argo(annotations.get(ARGO_TRACKING)?))
}

pub fn image_updater(annotations: &BTreeMap<String, String>) -> bool {
    annotations.keys().any(|key| key.starts_with(IMAGE_UPDATER))
}

fn flux(labels: &BTreeMap<String, String>, group: &str, tool: Tool) -> Option<Owner> {
    let filled = |part: &str| {
        labels
            .get(&format!("{group}/{part}"))
            .filter(|value| !value.is_empty())
            .cloned()
    };
    Some(Owner {
        tool,
        name: filled("name")?,
        namespace: filled("namespace"),
    })
}

fn argo(tracking: &str) -> Option<Owner> {
    let application = tracking.split(':').next()?;
    let (namespace, name) = match application.split_once('_') {
        Some((namespace, name)) => (Some(namespace.to_owned()), name),
        None => (None, application),
    };
    (!name.is_empty()).then(|| Owner {
        tool: Tool::ArgoApplication,
        name: name.to_owned(),
        namespace,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn owners_are_read_from_the_marks_of_flux_and_argo_cd() {
        let owner = |tool, name: &str, namespace: Option<&str>| {
            Some(Owner {
                tool,
                name: name.to_owned(),
                namespace: namespace.map(str::to_owned),
            })
        };
        for (labels, annotations, expected) in [
            (map(&[("app", "checkout")]), map(&[]), None),
            (
                map(&[
                    ("kustomize.toolkit.fluxcd.io/name", "apps"),
                    ("kustomize.toolkit.fluxcd.io/namespace", "flux-system"),
                ]),
                map(&[]),
                owner(Tool::FluxKustomization, "apps", Some("flux-system")),
            ),
            (
                map(&[("helm.toolkit.fluxcd.io/name", "redis")]),
                map(&[]),
                owner(Tool::FluxRelease, "redis", None),
            ),
            (
                map(&[("kustomize.toolkit.fluxcd.io/name", "")]),
                map(&[]),
                None,
            ),
            (
                map(&[]),
                map(&[(
                    "argocd.argoproj.io/tracking-id",
                    "storefront:apps/Deployment:shop/storefront",
                )]),
                owner(Tool::ArgoApplication, "storefront", None),
            ),
            (
                map(&[]),
                map(&[(
                    "argocd.argoproj.io/tracking-id",
                    "team_storefront:apps/Deployment:shop/storefront",
                )]),
                owner(Tool::ArgoApplication, "storefront", Some("team")),
            ),
            (
                map(&[]),
                map(&[("argocd.argoproj.io/tracking-id", ":apps/Deployment:a/b")]),
                None,
            ),
        ] {
            assert_eq!(of(&labels, &annotations), expected);
        }
        assert!(image_updater(&map(&[("keel.sh/policy", "minor")])));
        assert!(!image_updater(&map(&[("example.com/keel.sh", "minor")])));
    }
}
