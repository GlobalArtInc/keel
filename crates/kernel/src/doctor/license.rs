use chrono::{DateTime, SecondsFormat, Utc};
use keel_sdk::ProductManifest;
use keel_sdk::system::Features;
use keel_sdk::types::LicenseState;

use super::{Check, LICENSE, Status};

const NOT_READ: &str = "not read here: the edition and the key are known to the running service";

pub(super) fn check(
    products: &[&'static ProductManifest],
    features: Option<&dyn Features>,
) -> Check {
    let Some(features) = features else {
        return Check::ok(LICENSE, NOT_READ);
    };
    let mut status = Status::Ok;
    let mut parts = Vec::new();
    if products.is_empty() {
        parts.push("no product is enabled".to_owned());
    }
    for product in products {
        match features.edition(product) {
            Some(edition) => parts.push(format!("{} edition {edition}", product.id)),
            None if product.editions.is_empty() => {
                parts.push(format!("{} has no editions", product.id))
            }
            None => {
                status = Status::Warn;
                parts.push(format!(
                    "{} has no edition under the installed license key",
                    product.id
                ));
            }
        }
    }
    if let Some(license) = features.license() {
        let (key_status, text) = match license.state {
            LicenseState::None => (Status::Ok, "no license key installed".to_owned()),
            LicenseState::Valid => (
                Status::Ok,
                format!("license key valid until {}", moment(license.expires_at)),
            ),
            LicenseState::Grace => (
                Status::Warn,
                format!(
                    "license key expired at {}; grace period ends at {}",
                    moment(license.expires_at),
                    moment(license.grace_ends_at)
                ),
            ),
            LicenseState::ReadOnly => (
                Status::Warn,
                format!(
                    "license key expired at {} and its grace period ended at {}; the installation is read-only",
                    moment(license.expires_at),
                    moment(license.grace_ends_at)
                ),
            ),
        };
        status = status.max(key_status);
        parts.push(text);
    }
    Check::new(LICENSE, status, parts.join("; "))
}

fn moment(at: Option<DateTime<Utc>>) -> String {
    at.map_or_else(
        || "an unknown time".to_owned(),
        |at| at.to_rfc3339_opts(SecondsFormat::Secs, true),
    )
}

#[cfg(test)]
mod tests {
    use keel_sdk::types::BootLicense;
    use keel_sdk::{Brand, Edition, LevelLabels};

    use super::*;

    struct Held {
        edition: Option<&'static str>,
        license: Option<BootLicense>,
    }

    impl Features for Held {
        fn enabled(&self) -> Vec<String> {
            Vec::new()
        }

        fn allows(&self, _feature: &str) -> bool {
            false
        }

        fn edition(&self, _product: &ProductManifest) -> Option<String> {
            self.edition.map(str::to_owned)
        }

        fn license(&self) -> Option<BootLicense> {
            self.license.clone()
        }
    }

    fn product(editions: &'static [Edition]) -> &'static ProductManifest {
        Box::leak(Box::new(ProductManifest {
            id: "zones",
            name: "product.zones.brand",
            version: "0.1.0",
            api: 1,
            brand: Brand {
                logo: "product.zones.logo",
                hue: 0,
                chroma: 0.0,
            },
            modules: &[],
            bridges: &[],
            menu: &[],
            levels: LevelLabels {
                labels: &[],
                disabled: &[],
            },
            account_kinds: &[],
            editions,
            i18n: &[],
            assets: &[],
        }))
    }

    fn key(state: LicenseState) -> Option<BootLicense> {
        Some(BootLicense {
            state,
            expires_at: Some("2026-12-31T00:00:00Z".parse().unwrap()),
            grace_ends_at: Some("2027-01-30T00:00:00Z".parse().unwrap()),
        })
    }

    fn held(edition: Option<&'static str>, license: Option<BootLicense>) -> Held {
        Held { edition, license }
    }

    #[test]
    fn the_check_names_the_edition_of_each_product_and_the_state_of_the_key() {
        let products = [product(&[Edition {
            id: "lite",
            features: &[],
        }])];
        let unread = check(&products, None);
        assert_eq!(
            (unread.status, unread.message.as_str()),
            (Status::Ok, NOT_READ)
        );
        let edition_only = check(&products, Some(&held(Some("pro"), None)));
        assert_eq!(edition_only.status, Status::Ok);
        assert_eq!(edition_only.message, "zones edition pro");
        let none = check(
            &products,
            Some(&held(Some("lite"), key(LicenseState::None))),
        );
        assert_eq!(none.status, Status::Ok);
        assert_eq!(none.message, "zones edition lite; no license key installed");
        let valid = check(
            &products,
            Some(&held(Some("pro"), key(LicenseState::Valid))),
        );
        assert_eq!(valid.status, Status::Ok);
        assert_eq!(
            valid.message,
            "zones edition pro; license key valid until 2026-12-31T00:00:00Z"
        );
        let empty = check(&[], Some(&held(None, key(LicenseState::None))));
        assert_eq!(
            empty.message,
            "no product is enabled; no license key installed"
        );
    }

    #[test]
    fn an_expired_key_or_a_product_the_key_does_not_list_is_a_warning() {
        let products = [product(&[Edition {
            id: "lite",
            features: &[],
        }])];
        let grace = check(
            &products,
            Some(&held(Some("pro"), key(LicenseState::Grace))),
        );
        assert_eq!(grace.status, Status::Warn);
        assert_eq!(
            grace.message,
            "zones edition pro; license key expired at 2026-12-31T00:00:00Z; grace period ends at 2027-01-30T00:00:00Z"
        );
        let read_only = check(
            &products,
            Some(&held(Some("pro"), key(LicenseState::ReadOnly))),
        );
        assert_eq!(read_only.status, Status::Warn);
        assert!(read_only.message.ends_with("the installation is read-only"));
        let unlisted = check(&products, Some(&held(None, key(LicenseState::Valid))));
        assert_eq!(unlisted.status, Status::Warn);
        assert!(
            unlisted
                .message
                .starts_with("zones has no edition under the installed license key"),
            "{}",
            unlisted.message
        );
        let no_editions = check(&[product(&[])], Some(&held(None, key(LicenseState::Valid))));
        assert_eq!(no_editions.status, Status::Ok);
        assert!(
            no_editions.message.starts_with("zones has no editions"),
            "{}",
            no_editions.message
        );
    }
}
