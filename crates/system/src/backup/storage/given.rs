use keel_sdk::prelude::*;
use keel_sdk::system::SecretCipher;
use keel_storage::{Client, Invalid, Keys, Place, Style};

use super::entity::Model;
use super::reason::unfit;
use super::seal::{PASSWORD_MAX, PASSWORD_MIN, accepted};
use super::{ERROR_SEALED, unsealed};
use crate::present::present;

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
const ERROR_KEYED: &str = "backup.storage.error.keyed";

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
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>", length(max = FOLDER_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.folder" })))]
    pub folder: Option<Option<String>>,
    #[schemars(length(min = 1, max = ACCESS_MAX))]
    pub access_key: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>", length(max = REGION_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.region" })))]
    pub region: Option<Option<String>>,
    #[serde(default)]
    #[schemars(with = "Addressing", extend("default" = "auto", "x-ui" = json!({ "control": "switcher", "help": "backup.storage.help.addressing" })))]
    pub addressing: Option<Addressing>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<u32>", range(min = 1, max = LIMIT_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.limit" })))]
    pub limit_gib: Option<Option<u32>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>", length(max = CLASS_MAX), extend("x-ui" = json!({ "help": "backup.storage.help.storage_class" })))]
    pub storage_class: Option<Option<String>>,
    #[serde(default)]
    #[schemars(with = "bool", extend("default" = true, "x-ui" = json!({ "help": "backup.storage.help.encrypt" })))]
    pub encrypt: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "help": "backup.storage.help.password" }), "minLength" = PASSWORD_MIN, "maxLength" = PASSWORD_MAX))]
    pub password: Option<Secret>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "backup.storage.caption.saved" })))]
    pub saved: bool,
}

impl Given {
    pub(super) fn first_password(&self, encrypt: bool) -> Result<Option<&Secret>> {
        encrypt
            .then(|| accepted(self.password.as_ref(), self.saved))
            .transpose()
    }

    pub(super) fn no_password(&self) -> Result<Option<&Secret>> {
        match self.password {
            Some(_) => Err(KeelError::validation(ERROR_KEYED).field("password")),
            None => Ok(None),
        }
    }
}

pub(super) fn place(
    endpoint: &str,
    bucket: &str,
    folder: &str,
    region: Option<&str>,
    style: Style,
) -> Result<Place, Invalid> {
    let endpoint = endpoint.trim();
    let endpoint = if endpoint.contains("://") {
        endpoint.to_owned()
    } else {
        format!("{HTTPS}{endpoint}")
    };
    let folder = folder.trim().trim_matches('/');
    Place::new(&endpoint, bucket.trim(), folder, typed(region), style)
}

pub(super) struct Wanted {
    pub name: String,
    pub place: Place,
    pub encrypt: bool,
    region: Option<String>,
    addressing: Addressing,
    pub class: Option<String>,
    pub access: String,
    pub limit_bytes: Option<i64>,
}

impl Wanted {
    pub(super) fn read(given: &Given, before: Option<&Model>) -> Result<Self> {
        let name = given.name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(KeelError::validation(ERROR_NAME).field("name"));
        }
        let folder = match &given.folder {
            Some(named) => named.as_deref(),
            None => before.map(|row| row.prefix.as_str()),
        };
        let region = typed(match &given.region {
            Some(named) => named.as_deref(),
            None => before.map(|row| row.region.as_str()),
        });
        let addressing = given.addressing.unwrap_or_else(|| {
            before.map_or(Addressing::default(), |row| {
                Addressing::of(row.style.as_deref())
            })
        });
        let place = place(
            &given.endpoint,
            &given.bucket,
            folder.unwrap_or_default(),
            region,
            addressing.style(),
        )
        .map_err(unfit)?;
        let class = typed(match &given.storage_class {
            Some(named) => named.as_deref(),
            None => before.and_then(|row| row.storage_class.as_deref()),
        })
        .map(str::to_ascii_uppercase);
        if class
            .as_deref()
            .is_some_and(|class| ARCHIVES.contains(&class))
        {
            return Err(KeelError::validation(ERROR_ARCHIVE).field("storageClass"));
        }
        let encrypt = given
            .encrypt
            .unwrap_or_else(|| before.is_none_or(|row| row.encrypt) || given.password.is_some());
        let limit_bytes = match given.limit_gib {
            Some(named) => named.map(|gib| i64::from(gib) << GIB),
            None => before.and_then(|row| row.limit_bytes),
        };
        Ok(Self {
            name: name.to_owned(),
            place,
            encrypt,
            region: region.map(str::to_owned),
            addressing,
            class,
            access: given.access_key.trim().to_owned(),
            limit_bytes,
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

    pub(super) fn is_at(&self, row: &Model) -> bool {
        self.place.endpoint() == row.endpoint
            && self.place.bucket() == row.bucket
            && self.place.prefix() == row.prefix
    }

    pub(super) fn is_as_checked(&self, row: &Model) -> bool {
        self.is_where(row)
            && row.prefix == self.place.prefix()
            && self.region.as_deref() == Some(row.region.as_str())
            && self.addressing == Addressing::of(row.style.as_deref())
            && row.storage_class == self.class
    }

    pub(super) fn reached(&self, secret: &str) -> Result<Reached> {
        Keys::new(&self.access, secret)
            .and_then(|keys| Reached::new(self.place.clone(), keys, self.class.as_deref()))
            .map_err(unfit)
    }
}

pub(super) struct Reached {
    pub place: Place,
    pub keys: Keys,
    pub class: Option<String>,
    pub client: Client,
}

impl Reached {
    fn new(place: Place, keys: Keys, class: Option<&str>) -> Result<Self, Invalid> {
        let client = Client::new(place.clone(), keys.clone(), None)?.with_class(class)?;
        Ok(Self {
            place,
            keys,
            class: class.map(str::to_owned),
            client,
        })
    }

    pub(super) fn kept(row: &Model, cipher: &dyn SecretCipher) -> Result<Self> {
        let secret = unsealed(cipher, &row.secret_sealed)?;
        Keys::new(&row.access_key, secret.expose())
            .and_then(|keys| Self::new(place_of(row)?, keys, row.storage_class.as_deref()))
            .map_err(|invalid| match invalid {
                Invalid::Trust => unfit(invalid),
                _ => KeelError::unavailable(ERROR_SEALED),
            })
    }

    pub(super) fn found(self, region: &str, style: Style) -> Result<Self> {
        let place = &self.place;
        Place::new(
            place.endpoint(),
            place.bucket(),
            place.prefix(),
            Some(region),
            style,
        )
        .and_then(|place| Self::new(place, self.keys, self.class.as_deref()))
        .map_err(unfit)
    }
}

pub(super) fn is_same_place(row: &Model, endpoint: &str, bucket: &str, access: &str) -> bool {
    row.endpoint == endpoint && row.bucket == bucket && row.access_key == access
}

fn place_of(row: &Model) -> Result<Place, Invalid> {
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
