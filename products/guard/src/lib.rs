mod command;
mod section;
mod setup;
mod words;

use keel::prelude::*;

pub use command::COMMAND;

pub const LOGO: &str = "product.guard.logo";
pub const MARK: &str = "product.guard.mark";

pub static MANIFEST: ProductManifest = ProductManifest {
    id: "guard",
    name: "product.guard.brand",
    version: env!("CARGO_PKG_VERSION"),
    api: keel::types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: LOGO,
        hue: 264,
        chroma: 0.18,
    },
    modules: &[&keel_host::MODULE, &keel_guard_firewall::MODULE],
    companion: true,
    bridges: &[],
    menu: &[],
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
        programs: &["guard"],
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
    fn the_bundle_is_a_companion_with_the_firewall_module_and_no_group_of_its_own() {
        assert_eq!(MANIFEST.id, "guard");
        assert!(MANIFEST.companion);
        assert!(MANIFEST.menu.is_empty());
        let modules: Vec<_> = MANIFEST.module_ids().collect();
        assert_eq!(modules, ["host", "guard"]);
        let setup = MANIFEST.setup.expect("the firewall needs nftables");
        assert_eq!(setup.programs, ["guard"]);
        assert_eq!(setup.through.id, "host");
        for (lang, messages) in MANIFEST.i18n {
            let messages: Value = serde_json::from_str(messages).expect("a JSON dictionary");
            assert_eq!(messages["product"]["guard"]["brand"], "KeelGuard", "{lang}");
        }
    }

    #[test]
    fn the_logo_is_drawn_in_the_platform_palette() {
        assert_eq!(MANIFEST.logo().expect("the logo asset").id, LOGO);
        assert_eq!(MANIFEST.mark().expect("the mark asset").id, MARK);
        for asset in MANIFEST.assets {
            let svg = std::str::from_utf8(asset.bytes).expect("an SVG document");
            assert!(svg.starts_with("<svg"));
            let mut fills = svg
                .split("fill=\"")
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
                .peekable();
            assert!(fills.peek().is_some());
            assert!(fills.all(|fill| fill == PLATFORM_FILL), "{}", asset.id);
        }
    }
}
