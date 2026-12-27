use keel::prelude::*;

pub(crate) fn containers() -> ComponentDef {
    ComponentDef::new(
        "containers.container",
        "containers.container.component.title",
    )
    .icon("boxes")
    .order(100)
    .covers([
        "containers.image",
        "containers.volume",
        "containers.network",
        "containers.publication",
        "containers_publication",
        "containers.server",
        "containers_server",
    ])
}

pub(crate) fn registries() -> ComponentDef {
    ComponentDef::new("containers.registry", "containers.registry.component.title")
        .icon("store")
        .order(120)
}
