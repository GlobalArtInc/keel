use keel_sdk::prelude::*;
use keel_storage::{Client, Keys, Place, Style};

use super::entity::Model;
use super::reason::unfit;

const NAME_MAX: usize = 60;
const ENDPOINT_MAX: usize = 512;
const BUCKET_MAX: usize = 63;
const FOLDER_MAX: usize = 512;
const ACCESS_MAX: usize = 256;
pub(super) const SECRET_MAX: usize = 1 << 10;
const REGION_MAX: usize = 64;
const CLASS_MAX: usize = 32;
const LIMIT_MAX: u32 = 1 << 24;
const GIB: u32 = 30;
const HTTPS: &str = "https://";
const ARCHIVES: [&str; 2] = ["DEEP_ARCHIVE", "GLACIER"];
const ERROR_NAME: &str = "backup.storage.error.name";
const ERROR_ARCHIVE: &str = "backup.storage.error.archive";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageAddressing",
    rename_all = "lowercase"
)]
pub(super) enum Addressing {
    #[default]
    Auto,
    Subdomain,
    Path,
}

impl Addressing {
    pub(super) fn of(style: Option<&str>) -> Self {
        match style.and_then(style_of) {
            Some(Style::Host) => Self::Subdomain,
            Some(Style::Path) => Self::Path,
            None => Self::Auto,
        }
    }

    fn style(self) -> Style {
        match self {
            Self::Auto => Style::default(),
            Self::Subdomain => Style::Host,
            Self::Path => Style::Path,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageFields",
    rename_all = "camelCase"
)]
pub(super) struct Given {
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.name" })))]
    pub name: String,
    #[schemars(length(min = 1, max = ENDPOINT_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.endpoint" })))]
    pub endpoint: String,
    #[schemars(length(min = 1, max = BUCKET_MAX))]
    pub bucket: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = FOLDER_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.folder" })))]
    pub folder: Option<String>,
    #[schemars(length(min = 1, max = ACCESS_MAX))]
    pub access_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = REGION_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.region" })))]
    pub region: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "switcher", "help": "backup.storage.help.addressing" })))]
    pub addressing: Addressing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = LIMIT_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.limit" })))]
    pub limit_gib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = CLASS_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.storage_class" })))]
    pub storage_class: Option<String>,
}

pub(super) struct Wanted {
    pub name: String,
    pub place: Place,
    region: Option<String>,
    addressing: Addressing,
    pub class: Option<String>,
    pub access: String,
    pub limit_bytes: Option<i64>,
}

impl Wanted {
    pub(super) fn read(given: &Given) -> Result<Self> {
        let name = given.name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(KeelError::validation(ERROR_NAME).field("name"));
        }
        let endpoint = given.endpoint.trim();
        let endpoint = if endpoint.contains("://") {
            endpoint.to_owned()
        } else {
            format!("{HTTPS}{endpoint}")
        };
        let region = typed(given.region.as_deref());
        let place = Place::new(
            &endpoint,
            given.bucket.trim(),
            given
                .folder
                .as_deref()
                .unwrap_or_default()
                .trim()
                .trim_matches('/'),
            region,
            given.addressing.style(),
        )
        .map_err(unfit)?;
        let class = typed(given.storage_class.as_deref()).map(str::to_ascii_uppercase);
        if class
            .as_deref()
            .is_some_and(|class| ARCHIVES.contains(&class))
        {
            return Err(KeelError::validation(ERROR_ARCHIVE).field("storageClass"));
        }
        Ok(Self {
            name: name.to_owned(),
            place,
            region: region.map(str::to_owned),
            addressing: given.addressing,
            class,
            access: given.access_key.trim().to_owned(),
            limit_bytes: given.limit_gib.map(|gib| i64::from(gib) << GIB),
        })
    }

    pub(super) fn is_where(&self, row: &Model) -> bool {
        is_same_place(
            row,
            self.place.endpoint(),
            self.place.bucket(),
            &self.access,
        )
    }

    pub(super) fn is_as_checked(&self, row: &Model) -> bool {
        self.is_where(row)
            && row.prefix == self.place.prefix()
            && self.region.as_deref() == Some(row.region.as_str())
            && self.addressing == Addressing::of(row.style.as_deref())
            && row.storage_class == self.class
    }

    pub(super) fn client(&self, secret: &str) -> Result<Reached> {
        reached(
            self.place.clone(),
            &self.access,
            secret,
            self.class.as_deref(),
        )
        .map_err(unfit)
    }
}

pub(super) struct Reached {
    pub place: Place,
    pub keys: Keys,
    pub class: Option<String>,
    pub client: Client,
}

pub(super) fn reached(
    place: Place,
    access: &str,
    secret: &str,
    class: Option<&str>,
) -> Result<Reached, keel_storage::Invalid> {
    let keys = Keys::new(access, secret)?;
    let client = Client::new(place.clone(), keys.clone(), None)?.with_class(class)?;
    Ok(Reached {
        place,
        keys,
        class: class.map(str::to_owned),
        client,
    })
}

pub(super) fn is_same_place(row: &Model, endpoint: &str, bucket: &str, access: &str) -> bool {
    row.endpoint == endpoint && row.bucket == bucket && row.access_key == access
}

pub(super) fn place_of(row: &Model) -> Result<Place, keel_storage::Invalid> {
    let style = row.style.as_deref().and_then(style_of).unwrap_or_default();
    Place::new(
        &row.endpoint,
        &row.bucket,
        &row.prefix,
        Some(&row.region),
        style,
    )
}

pub(super) fn word_of(style: Style) -> &'static str {
    match style {
        Style::Path => "path",
        Style::Host => "host",
    }
}

pub(super) fn gib_of(bytes: i64) -> i64 {
    bytes >> GIB
}

pub(super) fn address_of(endpoint: &str) -> &str {
    endpoint
        .strip_prefix(HTTPS)
        .unwrap_or(endpoint)
        .trim_end_matches('/')
}

fn style_of(word: &str) -> Option<Style> {
    [Style::Path, Style::Host]
        .into_iter()
        .find(|style| word_of(*style) == word)
}

fn typed(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}
