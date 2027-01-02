mod setup;
mod words;

use keel::prelude::*;
use keel::sdk::ProductSetup;

pub use setup::COMMAND;

#[cfg(feature = "webmail")]
pub static WEBMAIL: keel::Mount = keel::Mount {
    path: "/webmail",
    socket: "/run/keel-webmail/http.sock",
    cookies: &["__Host-keel_mail", "__Host-keel_mail_known"],
    body_limit: 512 * 1024,
    off_pages: &[
        keel::OffPage {
            language: "en",
            html: include_str!("webmail/off.en.html"),
        },
        keel::OffPage {
            language: "ru",
            html: include_str!("webmail/off.ru.html"),
        },
    ],
};

const LOGO: &str = "product.panel.logo";
const MARK: &str = "product.panel.mark";

pub static MANIFEST: ProductManifest = ProductManifest {
    id: "panel",
    name: "product.panel.brand",
    version: env!("CARGO_PKG_VERSION"),
    api: keel::types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: LOGO,
        hue: 264,
        chroma: 0.18,
    },
    modules: &[
        &keel_host::MODULE,
        &keel_dbclient::MODULE,
        &keel_hosting_users::MODULE,
        &keel_hosting_web::MODULE,
        &keel_hosting_ssl::MODULE,
        &keel_hosting_db::MODULE,
        &keel_hosting_mail::MODULE,
        &keel_hosting_ftp::MODULE,
        &keel_hosting_backup::MODULE,
        &keel_hosting_services::MODULE,
        #[cfg(feature = "access")]
        &keel_hosting_schedule::MODULE,
        #[cfg(feature = "access")]
        &keel_hosting_access::MODULE,
        &keel_import::MODULE,
    ],
    companion: false,
    bridges: &[Bridge {
        to: "dns",
        local: &keel_dns_local::MODULE,
        remote: &keel_dns_peer::MODULE,
        remote_needs_peer: true,
    }],
    menu: &[MenuGroup {
        id: "panel",
        label: "menu.panel",
        icon: "layers",
        order: 10,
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
        programs: &["web"],
        through: &keel_host::MODULE,
        tell: words::tell,
    }),
};

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    const PLATFORM_FILL: &str = "#3a69e4";

    #[cfg(feature = "webmail")]
    #[test]
    fn the_pages_of_mail_that_is_off_are_in_english_first_and_load_nothing() {
        let languages: Vec<&str> = WEBMAIL.off_pages.iter().map(|page| page.language).collect();
        assert_eq!(languages, ["en", "ru"]);
        for page in WEBMAIL.off_pages {
            let language = format!("<html lang=\"{}\">", page.language);
            assert!(page.html.contains(&language), "{language}");
            for loads in ["<script", "<style", "<link", "src=", "href=", "url("] {
                assert!(!page.html.contains(loads), "{language} has {loads}");
            }
        }
    }

    #[test]
    fn the_bundle_names_its_modules_the_dns_bridge_and_one_group() {
        assert_eq!(MANIFEST.id, "panel");
        assert_eq!(
            MANIFEST.module_ids().collect::<Vec<_>>(),
            [
                "host",
                "dbclient",
                "hosting",
                "hosting_site",
                "hosting_certificate",
                "hosting_database",
                "hosting_mail",
                "hosting_ftp",
                "hosting_backup",
                "hosting_service",
                #[cfg(feature = "access")]
                "hosting_schedule",
                #[cfg(feature = "access")]
                "hosting_access",
                "import"
            ]
        );
        assert_eq!(MANIFEST.bridges.len(), 1);
        assert_eq!(MANIFEST.bridges[0].to, "dns");
        assert_eq!(MANIFEST.bridges[0].side(true).id, "dns_local");
        assert_eq!(MANIFEST.bridges[0].side(false).id, "dns_peer");
        let setup = MANIFEST.setup.expect("the sites need a web server");
        assert_eq!(setup.programs, ["web"]);
        assert_eq!(setup.through.id, "host");
        assert_eq!(MANIFEST.menu.len(), 1);
        assert_eq!(MANIFEST.menu[0].id, "panel");
        assert_eq!(MANIFEST.menu[0].label, "menu.panel");
        assert_eq!(MANIFEST.menu[0].icon, "layers");
        let logo = MANIFEST.logo().expect("the logo asset");
        assert_eq!(logo.id, LOGO);
        assert_eq!(logo.content_type, "image/svg+xml");
        let mark = MANIFEST.mark().expect("the mark asset");
        assert_eq!(mark.id, MARK);
        assert_eq!(mark.content_type, "image/svg+xml");
        for (_, json) in MANIFEST.i18n {
            let messages: Value = serde_json::from_str(json).expect("a JSON dictionary");
            assert_eq!(messages["product"]["panel"]["brand"], json!("KeelPanel"));
            assert_eq!(
                messages["menu"]["panel"].as_str().map(str::is_empty),
                Some(false)
            );
        }
    }

    #[test]
    fn the_logo_is_drawn_in_the_platform_palette() {
        let svg = std::str::from_utf8(MANIFEST.logo().expect("the logo asset").bytes)
            .expect("an SVG document");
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
