use std::fmt;

use keel_types::Level;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::module::ModuleDef;

pub struct ProductManifest {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub api: u32,
    pub brand: Brand,
    pub modules: &'static [&'static ModuleDef],
    pub companion: bool,
    pub bridges: &'static [Bridge],
    pub menu: &'static [MenuGroup],
    pub levels: LevelLabels,
    pub account_kinds: &'static [&'static str],
    pub i18n: &'static [(&'static str, &'static str)],
    pub assets: &'static [Asset],
    pub setup: Option<ProductSetup>,
}

#[derive(Clone, Copy)]
pub struct ProductSetup {
    pub programs: &'static [&'static str],
    pub through: &'static ModuleDef,
    pub tell: fn(&[ProgramOffer]) -> SetupWords,
}

impl fmt::Debug for ProductSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductSetup")
            .field("programs", &self.programs)
            .field("through", &self.through.id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramPresence {
    Installed,
    Partial,
    Foreign,
    Absent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgramOffer {
    pub program: String,
    pub state: ProgramPresence,
    pub allowed: bool,
    #[serde(default)]
    pub missing: Option<ProgramPolicy>,
    pub system: ProgramSystem,
    #[serde(default)]
    pub packages: Vec<ProgramPackage>,
    #[serde(default)]
    pub download: Option<u64>,
    #[serde(default)]
    pub disk: Option<u64>,
    #[serde(default)]
    pub facts: Option<Value>,
    #[serde(default)]
    pub refusal: Option<ProgramRefusal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramPolicy {
    pub key: String,
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramSystem {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    pub fits: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramPackage {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramRefusal {
    pub key: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Phrase {
    key: String,
    params: Map<String, Value>,
}

impl Phrase {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            params: Map::new(),
        }
    }

    pub fn with(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn params(&self) -> &Map<String, Value> {
        &self.params
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowWords {
    pub banner: Option<Phrase>,
    pub text: Vec<Phrase>,
    pub items: Vec<Phrase>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetupWords {
    pub refusal: Option<Phrase>,
    pub installs: Option<Phrase>,
    pub on: WindowWords,
    pub off: WindowWords,
    pub unfinished: Option<Phrase>,
}

#[derive(Clone, Copy)]
pub struct Bridge {
    pub to: &'static str,
    pub local: &'static ModuleDef,
    pub remote: &'static ModuleDef,
    pub remote_needs_peer: bool,
}

impl Bridge {
    pub fn side(&self, to_enabled: bool) -> &'static ModuleDef {
        if to_enabled { self.local } else { self.remote }
    }
}

impl fmt::Debug for Bridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bridge")
            .field("to", &self.to)
            .field("local", &self.local.id)
            .field("remote", &self.remote.id)
            .field("remote_needs_peer", &self.remote_needs_peer)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brand {
    pub logo: &'static str,
    pub hue: u16,
    pub chroma: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub id: &'static str,
    pub content_type: &'static str,
    pub bytes: &'static [u8],
}

impl fmt::Debug for Asset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Asset")
            .field("id", &self.id)
            .field("content_type", &self.content_type)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuGroup {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub order: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelLabels {
    pub labels: &'static [(Level, &'static str)],
    pub disabled: &'static [Level],
}

impl ProductManifest {
    pub fn module_ids(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.modules.iter().map(|module| module.id)
    }

    pub fn asset(&self, id: &str) -> Option<&'static Asset> {
        self.assets.iter().find(|asset| asset.id == id)
    }

    pub fn logo(&self) -> Option<&'static Asset> {
        self.asset(self.brand.logo)
    }

    pub fn mark(&self) -> Option<&'static Asset> {
        self.asset(&format!("product.{}.mark", self.id))
    }
}

impl fmt::Debug for ProductManifest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductManifest")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("version", &self.version)
            .field("api", &self.api)
            .field("brand", &self.brand)
            .field("modules", &self.module_ids().collect::<Vec<_>>())
            .field("companion", &self.companion)
            .field("bridges", &self.bridges)
            .field("menu", &self.menu)
            .field("levels", &self.levels)
            .field("account_kinds", &self.account_kinds)
            .field(
                "i18n",
                &self.i18n.iter().map(|(lang, _)| *lang).collect::<Vec<_>>(),
            )
            .field(
                "assets",
                &self.assets.iter().map(|asset| asset.id).collect::<Vec<_>>(),
            )
            .field("setup", &self.setup)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registrar::Registrar;

    fn init(_: &mut Registrar) -> crate::Result<()> {
        Ok(())
    }

    static NOTE: ModuleDef = ModuleDef {
        id: "note",
        version: "0.1.0",
        sdk: crate::VERSION,
        requires: &[],
        migrations: None,
        init,
    };

    static LOCAL: ModuleDef = ModuleDef {
        id: "dns_local",
        version: "0.1.0",
        sdk: crate::VERSION,
        requires: &[],
        migrations: None,
        init,
    };

    static REMOTE: ModuleDef = ModuleDef {
        id: "dns_peer",
        version: "0.1.0",
        sdk: crate::VERSION,
        requires: &[],
        migrations: None,
        init,
    };

    static DEMO: ProductManifest = ProductManifest {
        id: "demo",
        name: "product.demo.brand",
        version: "0.1.0",
        api: 1,
        brand: Brand {
            logo: "product.demo.logo",
            hue: 150,
            chroma: 0.1,
        },
        modules: &[&NOTE],
        companion: false,
        bridges: &[Bridge {
            to: "dns",
            local: &LOCAL,
            remote: &REMOTE,
            remote_needs_peer: true,
        }],
        menu: &[MenuGroup {
            id: "demo",
            label: "menu.demo",
            icon: "book-open",
            order: 10,
        }],
        levels: LevelLabels {
            labels: &[(Level::User, "product.demo.level.user")],
            disabled: &[Level::Reseller],
        },
        account_kinds: &["user"],
        i18n: &[("en", r#"{ "product": { "demo": { "brand": "Demo" } } }"#)],
        assets: &[
            Asset {
                id: "product.demo.logo",
                content_type: "image/svg+xml",
                bytes: b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
            },
            Asset {
                id: "product.demo.mark",
                content_type: "image/svg+xml",
                bytes: b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
            },
        ],
        setup: Some(ProductSetup {
            programs: &["podman"],
            through: &LOCAL,
            tell,
        }),
    };

    fn tell(offers: &[ProgramOffer]) -> SetupWords {
        SetupWords {
            unfinished: Some(Phrase::new("demo.setup.missing").with("count", offers.len())),
            ..SetupWords::default()
        }
    }

    #[test]
    fn an_offer_is_read_from_the_answer_of_the_agent_with_every_unknown_part_left_out() {
        let offer: ProgramOffer = serde_json::from_value(serde_json::json!({
            "program": "podman", "state": "partial", "allowed": true, "missing": null,
            "system": { "id": "debian", "version": null, "fits": false },
            "packages": [{ "name": "podman", "version": null }],
            "download": null, "disk": null, "facts": { "containers": 6 },
            "refusal": { "key": "host.error.download", "detail": null }
        }))
        .unwrap();
        assert_eq!(offer.state, ProgramPresence::Partial);
        assert_eq!(offer.packages[0].version, None);
        assert_eq!((offer.download, offer.disk), (None, None));
        assert_eq!(offer.refusal.as_ref().unwrap().key, "host.error.download");
        let setup = DEMO.setup.expect("the demo installs a program");
        let words = (setup.tell)(&[offer]);
        let phrase = words.unfinished.expect("a phrase");
        assert_eq!(phrase.key(), "demo.setup.missing");
        assert_eq!(phrase.params()["count"], serde_json::json!(1));
        assert!(
            format!("{DEMO:?}").contains(
                "setup: Some(ProductSetup { programs: [\"podman\"], through: \"dns_local\", .. })"
            ),
            "{DEMO:?}"
        );
    }

    #[test]
    fn a_bundle_lives_in_a_static_and_names_its_modules_by_definition() {
        assert_eq!(DEMO.module_ids().collect::<Vec<_>>(), ["note"]);
        assert!(std::ptr::eq(DEMO.modules[0], &NOTE));
        assert_eq!(
            LevelLabels::default(),
            LevelLabels {
                labels: &[],
                disabled: &[]
            }
        );
        assert_eq!(DEMO.menu[0].label, "menu.demo");
        assert_eq!(DEMO.levels.disabled, [Level::Reseller]);
        let debug = format!("{DEMO:?}");
        assert!(debug.contains("id: \"demo\""), "{debug}");
        assert!(debug.contains("modules: [\"note\"]"), "{debug}");
        assert!(
            debug.contains(
                "bridges: [Bridge { to: \"dns\", local: \"dns_local\", remote: \"dns_peer\", remote_needs_peer: true }]"
            ),
            "{debug}"
        );
        assert!(std::ptr::eq(DEMO.bridges[0].side(true), &LOCAL));
        assert!(std::ptr::eq(DEMO.bridges[0].side(false), &REMOTE));
        assert!(debug.contains("hue: 150"), "{debug}");
        assert!(debug.contains("i18n: [\"en\"]"), "{debug}");
        assert!(
            debug.contains("assets: [\"product.demo.logo\", \"product.demo.mark\"]"),
            "{debug}"
        );
    }

    #[test]
    fn a_bundle_finds_its_assets_by_id_and_the_logo_through_the_brand() {
        let logo = DEMO.logo().expect("the logo asset");
        assert_eq!(logo.id, "product.demo.logo");
        assert_eq!(logo.content_type, "image/svg+xml");
        assert!(logo.bytes.starts_with(b"<svg"));
        assert!(std::ptr::eq(logo, DEMO.asset("product.demo.logo").unwrap()));
        assert!(DEMO.asset("product.demo.icon").is_none());
        let mark = DEMO.mark().expect("the mark asset");
        assert_eq!(mark.id, "product.demo.mark");
        assert_eq!(
            format!("{logo:?}"),
            format!(
                "Asset {{ id: \"product.demo.logo\", content_type: \"image/svg+xml\", bytes: {} }}",
                logo.bytes.len()
            )
        );
    }
}
