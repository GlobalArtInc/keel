mod address;
mod command;
mod section;
mod service;
mod setup;
mod words;

use keel::prelude::*;
use keel::sdk::ProductSetup;

pub use command::COMMAND;

pub const LOGO: &str = "product.containers.logo";
pub const MARK: &str = "product.containers.mark";

pub static MANIFEST: ProductManifest = ProductManifest {
    id: "containers",
    name: "product.containers.brand",
    version: env!("CARGO_PKG_VERSION"),
    api: keel::types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: LOGO,
        hue: 264,
        chroma: 0.18,
    },
    modules: &[
        &keel_host::MODULE,
        &keel_containers_servers::MODULE,
        &keel_containers_core::MODULE,
        &keel_containers_publish::MODULE,
        &keel_containers_stacks::MODULE,
        &keel_containers_apps::MODULE,
    ],
    companion: true,
    bridges: &[Bridge {
        to: "panel",
        local: &keel_containers_publish_local::MODULE,
        remote: &keel_containers_publish_off::MODULE,
        remote_needs_peer: false,
    }],
    menu: &[MenuGroup {
        id: "containers",
        label: "menu.containers",
        icon: "boxes",
        order: 30,
    }],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    i18n: &[
        ("en", include_str!("../i18n/en.json")),
        ("ru", include_str!("../i18n/ru.json")),
    ],
    assets: &[
        Asset {
            id: LOGO,
            content_type: "image/svg+xml",
            bytes: include_bytes!("../brand/logo.svg"),
        },
        Asset {
            id: MARK,
            content_type: "image/svg+xml",
            bytes: include_bytes!("../brand/mark.svg"),
        },
    ],
    setup: Some(ProductSetup {
        programs: &["containers"],
        through: &keel_host::MODULE,
        tell: words::tell,
    }),
};

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    const PLATFORM_FILL: &str = "#3a69e4";

    #[test]
    fn the_bundle_names_the_host_servers_containers_and_stacks_modules_and_one_group() {
        assert_eq!(MANIFEST.id, "containers");
        assert!(MANIFEST.companion);
        assert_eq!(
            MANIFEST.module_ids().collect::<Vec<_>>(),
            [
                "host",
                "containers_server",
                "containers",
                "containers_publication",
                "containers_stack",
                "containers_app"
            ]
        );
        let setup = MANIFEST.setup.expect("the containers need an engine");
        assert_eq!(setup.programs, ["containers"]);
        assert_eq!(setup.through.id, "host");
        assert_eq!(MANIFEST.menu.len(), 1);
        assert_eq!(MANIFEST.menu[0].id, "containers");
        assert_eq!(MANIFEST.menu[0].label, "menu.containers");
        assert_eq!(MANIFEST.menu[0].icon, "boxes");
        let logo = MANIFEST.logo().expect("the logo asset");
        assert_eq!(logo.id, LOGO);
        assert_eq!(logo.content_type, "image/svg+xml");
        let mark = MANIFEST.mark().expect("the mark asset");
        assert_eq!(mark.id, MARK);
        assert_eq!(mark.content_type, "image/svg+xml");
        for (_, json) in MANIFEST.i18n {
            let messages: Value = serde_json::from_str(json).expect("a JSON dictionary");
            assert_eq!(
                messages["product"]["containers"]["brand"],
                json!("KeelContainers")
            );
            assert_eq!(
                messages["menu"]["containers"].as_str().map(str::is_empty),
                Some(false)
            );
        }
    }

    #[test]
    fn publishing_reaches_keelpanel_over_a_bridge_with_a_side_for_its_absence() {
        assert_eq!(MANIFEST.bridges.len(), 1);
        let bridge = &MANIFEST.bridges[0];
        assert_eq!(bridge.to, "panel");
        assert_eq!(bridge.local.id, "containers_publication_local");
        assert_eq!(bridge.remote.id, "containers_publication_off");
        assert!(!bridge.remote_needs_peer);
        for side in [bridge.local, bridge.remote] {
            assert!(!MANIFEST.module_ids().any(|id| id == side.id));
        }
    }

    #[test]
    fn the_logo_is_drawn_in_the_platform_palette() {
        for asset in MANIFEST.assets {
            let svg = std::str::from_utf8(asset.bytes).expect("an SVG document");
            assert!(svg.starts_with("<svg"));
            let colours: Vec<&str> = ["fill=\"", "stroke=\""]
                .iter()
                .flat_map(|attribute| svg.split(attribute).skip(1))
                .filter_map(|rest| rest.split('"').next())
                .filter(|colour| !colour.eq_ignore_ascii_case("#ffffff") && *colour != "none")
                .collect();
            assert!(!colours.is_empty());
            assert!(
                colours.iter().all(|colour| *colour == PLATFORM_FILL),
                "{colours:?}"
            );
        }
    }
}
