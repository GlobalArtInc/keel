use keel::prelude::*;

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("containers.stack", "containers.stack.component.title")
        .icon("blocks")
        .order(110)
        .covers(["containers_stack"])
        .needs(["containers.container"])
}
