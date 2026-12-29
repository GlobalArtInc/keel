use std::collections::BTreeMap;

use keel::prelude::*;
use keel::types::Check;

use crate::manifest::{App, Field, FieldKind};

const UNKNOWN: &str = "containers.app.error.field_unknown";
const MISSING: &str = "containers.app.error.field_missing";
const LONG: &str = "containers.app.error.field_long";
const CONTROL: &str = "containers.app.error.field_control";
const LOGIN: &str = "containers.app.error.login";
const RESERVED: &str = "containers.app.error.login_reserved";
const EMAIL: &str = "containers.app.error.email";
const TEXT_MAX: usize = 200;
const LOGIN_MAX: usize = 32;
const EMAIL_MAX: usize = 100;
const GITEA: &str = "gitea";
const RESERVED_BY_GITEA: [&str; 27] = [
    "api",
    "assets",
    "attachments",
    "avatar",
    "avatars",
    "captcha",
    "explore",
    "favicon.ico",
    "ghost",
    "gitea-actions",
    "issues",
    "login",
    "manifest.json",
    "metrics",
    "milestones",
    "notifications",
    "openapi3.v1.json",
    "org",
    "pulls",
    "repo",
    "repo-avatars",
    "robots.txt",
    "sitemap.xml",
    "ssh_info",
    "swagger.v1.json",
    "user",
    "v2",
];
const ENDINGS_OF_GITEA: [&str; 5] = [".keys", ".gpg", ".rss", ".atom", ".png"];

pub(crate) struct Filled {
    pub(crate) values: BTreeMap<String, String>,
    pub(crate) login: String,
}

pub(crate) fn fill(app: &App, given: &BTreeMap<String, String>) -> Result<Filled> {
    let known = |name: &str| app.fields.iter().any(|field| field.name == name);
    if let Some(unknown) = given.keys().find(|name| !known(name)) {
        return Err(KeelError::validation(UNKNOWN)
            .field("fields")
            .param("name", unknown.as_str()));
    }
    let mut filled = Filled {
        values: BTreeMap::new(),
        login: String::new(),
    };
    for field in &app.fields {
        let value = given.get(&field.name).map(|value| value.trim());
        let value = match value.filter(|value| !value.is_empty()) {
            Some(value) => checked(app, field, value)?,
            None => field
                .default
                .as_deref()
                .ok_or_else(|| wrong(MISSING, field))?,
        };
        if field.kind == FieldKind::Login {
            value.clone_into(&mut filled.login);
        }
        filled.values.insert(field.name.clone(), value.to_owned());
    }
    Ok(filled)
}

fn checked<'a>(app: &App, field: &Field, value: &'a str) -> Result<&'a str> {
    if value.chars().any(char::is_control) {
        return Err(wrong(CONTROL, field));
    }
    let limit = match field.kind {
        FieldKind::Text => field.max.map_or(TEXT_MAX, usize::from),
        FieldKind::Login => LOGIN_MAX,
        FieldKind::Email => EMAIL_MAX,
    };
    if value.chars().count() > limit {
        return Err(wrong(LONG, field).param("max", limit));
    }
    match field.kind {
        FieldKind::Text => {}
        FieldKind::Login => {
            if !is_login(value) {
                return Err(wrong(LOGIN, field));
            }
            if is_reserved(app, value) {
                return Err(wrong(RESERVED, field).param("login", value));
            }
        }
        FieldKind::Email => {
            if !Check::Email.matches(value) {
                return Err(wrong(EMAIL, field));
            }
        }
    }
    Ok(value)
}

fn wrong(key: &str, field: &Field) -> KeelError {
    KeelError::validation(key)
        .field(format!("fields.{}", field.name))
        .param("name", field.name.as_str())
}

fn is_login(value: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = value.as_bytes();
    let ends = [bytes.first(), bytes.last()];
    ends.into_iter()
        .all(|end| end.is_some_and(|byte| is_plain(*byte)))
        && bytes
            .iter()
            .all(|byte| is_plain(*byte) || b"._-".contains(byte))
        && bytes
            .windows(2)
            .all(|pair| is_plain(pair[0]) || is_plain(pair[1]))
}

fn is_reserved(app: &App, login: &str) -> bool {
    app.id == GITEA
        && (RESERVED_BY_GITEA.contains(&login)
            || ENDINGS_OF_GITEA.iter().any(|end| login.ends_with(end)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shipped::catalog;

    fn app(id: &str) -> App {
        let mut apps = catalog().apps.into_iter();
        apps.find(|app| app.id == id).expect("the application")
    }

    fn with(app: &App, name: &str, value: &str) -> Result<Filled, String> {
        let mut given = BTreeMap::from([
            ("adminLogin".to_owned(), "keeper".to_owned()),
            ("adminEmail".to_owned(), "keeper@example.com".to_owned()),
        ]);
        given.insert(name.to_owned(), value.to_owned());
        fill(app, &given).map_err(|error| error.key().to_owned())
    }

    #[test]
    fn a_login_begins_and_ends_with_a_letter_or_a_digit_and_has_no_two_separators_together() {
        let gitea = app("gitea");
        let long = "a".repeat(33);
        for good in ["a", "7", "keeper", "a.b-c_d", &long[..32], "admin"] {
            let filled = with(&gitea, "adminLogin", good);
            assert_eq!(filled.map(|filled| filled.login), Ok(good.to_owned()));
        }
        for bad in ["-a", "a.", "a..b", "a-_b", "Keeper", "a b", "ключ", "a$b"] {
            let refused = with(&gitea, "adminLogin", bad).err();
            assert_eq!(refused.as_deref(), Some(LOGIN), "{bad}");
        }
        let refused = with(&gitea, "adminLogin", &long).err();
        assert_eq!(refused.as_deref(), Some(LONG));
    }

    #[test]
    fn the_names_gitea_keeps_for_itself_are_refused_for_gitea_alone() {
        let (gitea, wordpress) = (app("gitea"), app("wordpress"));
        for name in ["user", "v2", "gitea-actions", "me.keys", "me.png"] {
            let refused = with(&gitea, "adminLogin", name).err();
            assert_eq!(refused.as_deref(), Some(RESERVED), "{name}");
            assert!(with(&wordpress, "adminLogin", name).is_ok(), "{name}");
        }
    }

    #[test]
    fn a_field_is_known_filled_short_enough_and_without_control_characters() {
        let wordpress = app("wordpress");
        let refused = |name: &str, value: &str| with(&wordpress, name, value).err();
        assert_eq!(refused("password", "a").as_deref(), Some(UNKNOWN));
        assert_eq!(refused("adminLogin", " ").as_deref(), Some(MISSING));
        assert_eq!(refused("adminEmail", "keeper@").as_deref(), Some(EMAIL));
        assert_eq!(refused("title", "a\nb").as_deref(), Some(CONTROL));
        assert_eq!(refused("title", "a\u{7f}b").as_deref(), Some(CONTROL));
        let (fits, long) = ("ё".repeat(80), "ё".repeat(81));
        assert_eq!(refused("title", &long).as_deref(), Some(LONG));
        for (given, kept) in [(fits.as_str(), fits.as_str()), ("  ", ""), (" a ", "a")] {
            let filled = with(&wordpress, "title", given).expect("a title");
            assert_eq!(filled.values["title"], kept);
        }
    }
}
