use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Map, Value};

use super::{Error, Project, Projects, nest, pretty};
use crate::descriptors::{LANGUAGES, kind_of};

const URL_ENV: &str = "KEEL_OWNLATE_URL";
const BUNDLES_PATH: &str = "/public/v1/ota";
const TIMEOUT: Duration = Duration::from_secs(60);
const PAUSES: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(5)];
const BODY_EXCERPT: usize = 300;

type Release = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug)]
pub struct Pull {
    url: String,
    pauses: [Duration; 2],
}

impl Pull {
    pub fn from_env(projects: &Projects) -> Self {
        Self::resolve(projects, |name| std::env::var(name).ok())
    }

    fn resolve(projects: &Projects, variable: impl Fn(&str) -> Option<String>) -> Self {
        let url = variable(URL_ENV)
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| projects.url.clone());
        Self {
            url: url.trim_end_matches('/').to_owned(),
            pauses: PAUSES,
        }
    }

    fn bundles_url(&self, project: &Project) -> String {
        format!(
            "{}{BUNDLES_PATH}/{}/bundles",
            self.url, project.distribution
        )
    }

    async fn fetch(&self, http: &reqwest::Client, project: &Project) -> Result<Release, Error> {
        let url = self.bundles_url(project);
        for pause in self.pauses {
            let error = match ask(http, &url).await {
                Ok(release) => return Ok(release),
                Err(error) => error,
            };
            let Some(reason) = passing(&error) else {
                return Err(error);
            };
            eprintln!(
                "keel-dev: GET {url} failed: {reason}; trying again in {} s",
                pause.as_secs()
            );
            tokio::time::sleep(pause).await;
        }
        ask(http, &url).await
    }
}

fn client() -> Result<reqwest::Client, Error> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(reqwest::Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()?)
}

async fn ask(http: &reqwest::Client, url: &str) -> Result<Release, Error> {
    let response = http
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await?;
    let status = response.status();
    if status != StatusCode::OK {
        let body = response
            .text()
            .await
            .unwrap_or_else(|error| error.to_string());
        return Err(Error::Answered {
            url: url.to_owned(),
            status: status.as_u16(),
            body: body.chars().take(BODY_EXCERPT).collect(),
        });
    }
    let body = response.text().await?;
    let value: Value = serde_json::from_str(&body).map_err(|_| Error::Payload {
        url: url.to_owned(),
        expected: "a JSON object",
        found: "body that is not JSON",
    })?;
    release_of(url, &value)
}

fn passing(error: &Error) -> Option<String> {
    match error {
        Error::Http(error)
            if error.is_connect()
                || error.is_timeout()
                || error.is_request()
                || error.is_body()
                || error.is_decode() =>
        {
            Some(causes(error))
        }
        Error::Answered {
            status: status @ (429 | 500..=599),
            ..
        } => Some(format!("the answer was {status}")),
        _ => None,
    }
}

fn causes(error: &reqwest::Error) -> String {
    let mut causes = Vec::new();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        causes.push(cause.to_string());
        source = cause.source();
    }
    if causes.is_empty() {
        return error.to_string();
    }
    causes.join(": ")
}

fn release_of(url: &str, value: &Value) -> Result<Release, Error> {
    let Value::Object(root) = value else {
        return Err(Error::Payload {
            url: url.to_owned(),
            expected: "a release object",
            found: kind_of(value),
        });
    };
    let Some(translations) = root.get("translations") else {
        return Err(Error::Incomplete {
            url: url.to_owned(),
            missing: "translations".to_owned(),
        });
    };
    let Value::Object(by_lang) = translations else {
        return Err(Error::Payload {
            url: url.to_owned(),
            expected: "an object of languages under translations",
            found: kind_of(translations),
        });
    };
    let mut release = Release::new();
    for lang in LANGUAGES {
        let Some(messages) = by_lang.get(lang) else {
            return Err(Error::Incomplete {
                url: url.to_owned(),
                missing: format!("the language {lang}"),
            });
        };
        let Value::Object(messages) = messages else {
            return Err(Error::Payload {
                url: url.to_owned(),
                expected: "an object of keys under each language",
                found: kind_of(messages),
            });
        };
        flatten(
            messages,
            &mut Vec::new(),
            release.entry(lang.to_owned()).or_default(),
        );
    }
    Ok(release)
}

fn flatten(
    messages: &Map<String, Value>,
    path: &mut Vec<String>,
    into: &mut BTreeMap<String, String>,
) {
    for (key, value) in messages {
        path.push(key.clone());
        match value {
            Value::Object(nested) => flatten(nested, path, into),
            Value::String(text) if !text.is_empty() => {
                into.insert(path.join("."), text.clone());
            }
            _ => {}
        }
        path.pop();
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pulled {
    written: Vec<PathBuf>,
    unchanged: usize,
}

impl fmt::Display for Pulled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for path in &self.written {
            writeln!(f, "wrote {}", path.display())?;
        }
        write!(
            f,
            "{} dictionaries written, {} unchanged",
            self.written.len(),
            self.unchanged
        )
    }
}

fn write(project: &Project, release: &Release, out: &Path) -> Result<Pulled, Error> {
    let mut split: BTreeMap<(&str, &str), BTreeMap<String, String>> = BTreeMap::new();
    for directory in project.directories.keys() {
        for lang in LANGUAGES {
            split.insert((directory.as_str(), lang), BTreeMap::new());
        }
    }
    for (lang, messages) in release {
        if !LANGUAGES.contains(&lang.as_str()) {
            continue;
        }
        for (key, text) in messages {
            if project.is_retired(key) {
                continue;
            }
            let Some((directory, _)) = project.place(key) else {
                return Err(Error::Unplaced {
                    origin: project.name.clone(),
                    key: key.clone(),
                });
            };
            if let Some(keys) = split.get_mut(&(directory, lang.as_str())) {
                keys.insert(key.clone(), text.clone());
            }
        }
    }
    let mut pulled = Pulled::default();
    for ((directory, lang), keys) in &split {
        let dir = out.join(directory);
        fs::create_dir_all(&dir).map_err(super::io(&dir))?;
        let path = dir.join(format!("{lang}.json"));
        let text = pretty(&Value::Object(nest(keys)));
        let current = match fs::read_to_string(&path) {
            Ok(current) => Some(current),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => return Err(Error::Io { path, source }),
        };
        if current.as_deref() == Some(text.as_str()) {
            pulled.unchanged += 1;
            continue;
        }
        fs::write(&path, text).map_err(super::io(&path))?;
        pulled.written.push(path);
    }
    Ok(pulled)
}

pub async fn pull(projects: &Projects, pull: &Pull, out: &Path) -> Result<Pulled, Error> {
    let http = client()?;
    let mut total = Pulled::default();
    for project in &projects.projects {
        let release = pull.fetch(&http, project).await?;
        let pulled = write(project, &release, out)?;
        total.written.extend(pulled.written);
        total.unchanged += pulled.unchanged;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Path as AxumPath, State};
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Mutex;

    use super::super::extract::tests::repository;
    use super::super::tests::projects;
    use super::super::{Catalogue, read_json};
    use super::*;

    fn leaves_of(path: &Path) -> BTreeMap<String, String> {
        let Value::Object(messages) = read_json(path).unwrap() else {
            panic!("{} is not an object", path.display());
        };
        Catalogue { messages }.leaves()
    }

    fn copy_tree(project: &Project, from: &Path, to: &Path) {
        for directory in project.directories.keys() {
            fs::create_dir_all(to.join(directory)).unwrap();
            for lang in LANGUAGES {
                let file = Path::new(directory).join(format!("{lang}.json"));
                fs::copy(from.join(&file), to.join(&file)).unwrap();
            }
        }
    }

    fn release_of_tree(project: &Project, root: &Path) -> Release {
        let mut release = Release::new();
        for directory in project.directories.keys() {
            for lang in LANGUAGES {
                let file = root.join(directory).join(format!("{lang}.json"));
                release
                    .entry(lang.to_owned())
                    .or_default()
                    .extend(leaves_of(&file));
            }
        }
        release
    }

    #[test]
    fn pull_splits_a_release_by_prefix_into_the_dictionaries_and_leaves_a_synced_tree_unchanged() {
        let repository = repository();
        let projects = Projects::load(&repository.join(super::super::PROJECTS_FILE)).unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let out = temporary.path().join("tree");
        let mut dictionaries = 0;
        for project in &projects.projects {
            copy_tree(project, &repository, &out);
            let release = release_of_tree(project, &repository);
            assert!(release["en"].len() >= 2, "{}", project.name);
            assert_eq!(release["en"].len(), release["ru"].len(), "{}", project.name);
            let synced = write(project, &release, &out).unwrap();
            assert!(synced.written.is_empty(), "{synced}");
            assert_eq!(
                synced.unchanged,
                project.directories.len() * LANGUAGES.len()
            );
            dictionaries += synced.unchanged;
        }
        assert_eq!(dictionaries, 80);

        let demo = projects.named("keel-demo").unwrap();
        let mut release = release_of_tree(demo, &repository);
        release
            .get_mut("ru")
            .unwrap()
            .insert("note.list.title".to_owned(), "Записки".to_owned());
        release
            .get_mut("en")
            .unwrap()
            .insert("note.tag.column.tag.hint".to_owned(), "A tag".to_owned());
        release
            .get_mut("en")
            .unwrap()
            .insert("menu.demo".to_owned(), "Demo!".to_owned());
        release.insert(
            "de".to_owned(),
            BTreeMap::from([("note.list.title".to_owned(), "Notizen".to_owned())]),
        );
        let changed = write(demo, &release, &out).unwrap();
        assert_eq!(
            changed.written,
            [
                out.join("products/demo/i18n/en.json"),
                out.join("products/demo/i18n/note/en.json"),
                out.join("products/demo/i18n/note/ru.json"),
            ]
        );
        assert_eq!(changed.unchanged, 1);
        assert!(
            changed
                .to_string()
                .ends_with("3 dictionaries written, 1 unchanged"),
            "{changed}"
        );
        assert!(!out.join("products/demo/i18n/note/de.json").exists());
        let note_en = read_json(&out.join("products/demo/i18n/note/en.json")).unwrap();
        assert_eq!(note_en["note"]["tag"]["column"]["tag"], json!("Tag"));
        assert_eq!(note_en["note"]["tag"]["column"]["tag.hint"], json!("A tag"));
        let note_ru = read_json(&out.join("products/demo/i18n/note/ru.json")).unwrap();
        assert_eq!(note_ru["note"]["list"]["title"], json!("Записки"));
        let demo_en = read_json(&out.join("products/demo/i18n/en.json")).unwrap();
        assert_eq!(
            demo_en,
            json!({ "menu": { "demo": "Demo!" }, "product": { "demo": { "brand": "Keel Demo" } } })
        );
        let text = fs::read_to_string(out.join("products/demo/i18n/en.json")).unwrap();
        assert_eq!(
            text,
            "{\n  \"menu\": {\n    \"demo\": \"Demo!\"\n  },\n  \"product\": {\n    \"demo\": {\n      \"brand\": \"Keel Demo\"\n    }\n  }\n}\n"
        );
        let again = write(demo, &release, &out).unwrap();
        assert!(again.written.is_empty(), "{again}");

        release
            .get_mut("en")
            .unwrap()
            .insert("dns.zone.list.title".to_owned(), "Zones".to_owned());
        match write(demo, &release, &out).unwrap_err() {
            Error::Unplaced { origin, key } => {
                assert_eq!(origin, "keel-demo");
                assert_eq!(key, "dns.zone.list.title");
            }
            other => panic!("expected an unplaced key, got {other}"),
        }

        let empty = Release::new();
        let fresh = temporary.path().join("fresh");
        let blank = write(demo, &empty, &fresh).unwrap();
        assert_eq!(blank.written.len(), 4);
        assert_eq!(
            fs::read_to_string(fresh.join("products/demo/i18n/note/ru.json")).unwrap(),
            "{}\n"
        );
    }

    #[test]
    fn a_retired_prefix_is_skipped_and_a_lookalike_key_is_still_unplaced() {
        let mut projects = projects();
        projects.projects[0].retired.push("license".to_owned());
        let core = projects.named("keel-core").unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let mut release = Release::from([(
            "en".to_owned(),
            BTreeMap::from([
                ("keel.name".to_owned(), "Name".to_owned()),
                ("license.action.install".to_owned(), "Install".to_owned()),
            ]),
        )]);
        let pulled = write(core, &release, temporary.path()).unwrap();
        assert!(!pulled.written.is_empty(), "{pulled}");
        for path in &pulled.written {
            let text = fs::read_to_string(path).unwrap();
            assert!(!text.contains("license"), "{}", path.display());
        }
        release
            .get_mut("en")
            .unwrap()
            .insert("licensed.x".to_owned(), "X".to_owned());
        match write(core, &release, temporary.path()).unwrap_err() {
            Error::Unplaced { origin, key } => {
                assert_eq!(origin, "keel-core");
                assert_eq!(key, "licensed.x");
            }
            other => panic!("expected an unplaced key, got {other}"),
        }
    }

    #[test]
    fn a_retired_key_inside_a_live_prefix_is_skipped_and_its_neighbours_are_written() {
        let mut projects = projects();
        projects.projects[0]
            .retired
            .push("keel.shell.about.edition".to_owned());
        let core = projects.named("keel-core").unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let release = Release::from([(
            "en".to_owned(),
            BTreeMap::from([
                ("keel.shell.about.edition".to_owned(), "Edition".to_owned()),
                (
                    "keel.shell.about.edition_note".to_owned(),
                    "Note".to_owned(),
                ),
                ("keel.shell.about.version".to_owned(), "Version".to_owned()),
            ]),
        )]);
        write(core, &release, temporary.path()).unwrap();
        assert_eq!(
            read_json(&temporary.path().join("crates/kernel/i18n/en.json")).unwrap(),
            json!({ "keel": { "shell": { "about": { "edition_note": "Note", "version": "Version" } } } })
        );
    }

    #[test]
    fn a_release_is_read_from_its_translations_flattening_nested_objects_and_skipping_empty_texts()
    {
        let release = release_of(
            "u",
            &json!({
                "version": 19,
                "splitByFiles": false,
                "translations": {
                    "en": { "keel.name": "Name", "keel": { "state": "State" }, "auth.login.title": "Sign in" },
                    "ru": { "keel.name": "Имя", "keel.state": "", "auth.login.title": null },
                    "de": { "keel.name": "Name" }
                }
            }),
        )
        .unwrap();
        assert_eq!(
            release,
            BTreeMap::from([
                (
                    "en".to_owned(),
                    BTreeMap::from([
                        ("auth.login.title".to_owned(), "Sign in".to_owned()),
                        ("keel.name".to_owned(), "Name".to_owned()),
                        ("keel.state".to_owned(), "State".to_owned()),
                    ])
                ),
                (
                    "ru".to_owned(),
                    BTreeMap::from([("keel.name".to_owned(), "Имя".to_owned())])
                ),
            ])
        );
        for (body, found) in [
            (json!([]), "array"),
            (json!({ "translations": 1 }), "number"),
            (
                json!({ "translations": { "en": "Name", "ru": {} } }),
                "string",
            ),
        ] {
            match release_of("u", &body).unwrap_err() {
                Error::Payload {
                    url, found: kind, ..
                } => {
                    assert_eq!(url, "u");
                    assert_eq!(kind, found);
                }
                other => panic!("expected a payload error, got {other}"),
            }
        }
        for (body, absent) in [
            (json!({ "version": 1 }), "translations"),
            (
                json!({ "translations": { "en": { "keel.name": "Name" } } }),
                "the language ru",
            ),
        ] {
            match release_of("u", &body).unwrap_err() {
                Error::Incomplete { url, missing } => {
                    assert_eq!(url, "u");
                    assert_eq!(missing, absent);
                }
                other => panic!("expected an incomplete release, got {other}"),
            }
        }
    }

    #[test]
    fn the_pull_takes_its_address_from_the_environment_or_the_projects_file() {
        let projects = projects();
        let default = Pull::resolve(&projects, |_| None);
        assert_eq!(default.url, "https://api.ownlate.test");
        assert_eq!(
            default.bundles_url(&projects.projects[1]),
            "https://api.ownlate.test/public/v1/ota/demo-key/bundles"
        );
        let empty = Pull::resolve(&projects, |_| Some(String::new()));
        assert_eq!(empty.url, "https://api.ownlate.test");
        let local = Pull::resolve(&projects, |name| {
            (name == "KEEL_OWNLATE_URL").then(|| "http://127.0.0.1:9/".to_owned())
        });
        assert_eq!(local.url, "http://127.0.0.1:9");
    }

    #[derive(Default)]
    struct Site {
        requests: Vec<(String, bool)>,
    }

    async fn bundles(
        State(site): State<Arc<Mutex<Site>>>,
        AxumPath(key): AxumPath<String>,
        headers: HeaderMap,
    ) -> Response {
        site.lock()
            .await
            .requests
            .push((key.clone(), headers.contains_key(header::AUTHORIZATION)));
        match key.as_str() {
            "core-key" => Json(json!({
                "version": 19,
                "languages": ["en", "ru"],
                "splitByFiles": false,
                "publishedAt": "2026-12-22T10:00:00.000Z",
                "translations": {
                    "en": { "keel.brand": "Keel", "keel.name": "Name", "menu.system": "System", "phx.close": "Close", "auth.login": "Login", "auth.login.title": "Sign in" },
                    "ru": { "keel.brand": "Keel", "keel.name": "Имя", "menu.system": "Система", "phx.close": "Закрыть", "auth.login": "Логин", "auth.login.title": "Вход" }
                }
            }))
            .into_response(),
            "demo-key" => Json(json!({
                "version": 3,
                "translations": {
                    "en": { "menu.demo": "Demo", "product.demo.brand": "Keel Demo", "note.list.title": "Notes" },
                    "ru": { "menu.demo": "Демо", "product.demo.brand": "Keel Demo", "note.list.title": "Заметки" }
                }
            }))
            .into_response(),
            "english-only-key" => Json(json!({
                "version": 3,
                "translations": { "en": { "menu.demo": "Demo" } }
            }))
            .into_response(),
            _ => (
                StatusCode::NOT_FOUND,
                Json(json!({ "statusCode": 404, "message": "Distribution not found" })),
            )
                .into_response(),
        }
    }

    async fn serve() -> (String, Arc<Mutex<Site>>) {
        let site = Arc::new(Mutex::new(Site::default()));
        let router = Router::new()
            .route("/public/v1/ota/{key}/bundles", get(bundles))
            .with_state(Arc::clone(&site));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (format!("http://{addr}"), site)
    }

    fn with_demo_key(mut projects: Projects, key: &str) -> Projects {
        projects.projects[1].distribution = key.to_owned();
        projects
    }

    #[tokio::test]
    async fn pull_fetches_the_published_release_of_every_project_without_a_token_and_writes_the_dictionaries()
     {
        let (url, site) = serve().await;
        let projects = projects();
        let resolved = Pull::resolve(&projects, |name| {
            (name == "KEEL_OWNLATE_URL").then(|| url.clone())
        });
        let temporary = tempfile::tempdir().unwrap();
        let out = temporary.path().join("tree");
        let pulled = pull(&projects, &resolved, &out).await.unwrap();
        assert_eq!(pulled.written.len(), 8);
        assert_eq!(pulled.unchanged, 0);
        assert_eq!(
            read_json(&out.join("crates/kernel/i18n/ru.json")).unwrap(),
            json!({ "keel": { "brand": "Keel", "name": "Имя" }, "menu": { "system": "Система" }, "phx": { "close": "Закрыть" } })
        );
        assert_eq!(
            read_json(&out.join("crates/system/i18n/auth/en.json")).unwrap(),
            json!({ "auth": { "login": "Login", "login.title": "Sign in" } })
        );
        assert_eq!(
            read_json(&out.join("products/demo/i18n/en.json")).unwrap(),
            json!({ "menu": { "demo": "Demo" }, "product": { "demo": { "brand": "Keel Demo" } } })
        );
        assert_eq!(
            read_json(&out.join("products/demo/i18n/note/ru.json")).unwrap(),
            json!({ "note": { "list": { "title": "Заметки" } } })
        );
        assert_eq!(
            site.lock().await.requests,
            [
                ("core-key".to_owned(), false),
                ("demo-key".to_owned(), false)
            ]
        );
        let again = pull(&projects, &resolved, &out).await.unwrap();
        assert!(again.written.is_empty(), "{again}");
        assert_eq!(again.unchanged, 8);
    }

    #[tokio::test]
    async fn pull_refuses_a_release_without_a_language_a_missing_distribution_and_an_unreachable_site()
     {
        let (url, _site) = serve().await;
        let temporary = tempfile::tempdir().unwrap();
        let out = temporary.path().join("tree");
        let at = |url: &str| {
            let url = url.to_owned();
            move |name: &str| (name == "KEEL_OWNLATE_URL").then(|| url.clone())
        };

        let english_only = with_demo_key(projects(), "english-only-key");
        let resolved = Pull::resolve(&english_only, at(&url));
        match pull(&english_only, &resolved, &out).await.unwrap_err() {
            Error::Incomplete {
                url: answered,
                missing,
            } => {
                assert!(
                    answered.ends_with("/public/v1/ota/english-only-key/bundles"),
                    "{answered}"
                );
                assert_eq!(missing, "the language ru");
            }
            other => panic!("expected an incomplete release, got {other}"),
        }

        let unpublished = with_demo_key(projects(), "nobody");
        let resolved = Pull::resolve(&unpublished, at(&url));
        match pull(&unpublished, &resolved, &out).await.unwrap_err() {
            Error::Answered {
                url: answered,
                status,
                body,
            } => {
                assert_eq!(answered, format!("{url}/public/v1/ota/nobody/bundles"));
                assert_eq!(status, 404);
                assert!(body.contains("Distribution not found"), "{body}");
            }
            other => panic!("expected a refusal, got {other}"),
        }

        let whole = projects();
        let resolved = without_pauses(Pull::resolve(&whole, at("http://127.0.0.1:1")));
        assert!(matches!(
            pull(&whole, &resolved, &out).await.unwrap_err(),
            Error::Http(_)
        ));
    }

    const GOOD: &str = r#"{"translations":{"en":{"menu.demo":"Demo"},"ru":{"menu.demo":"Demo"}}}"#;

    fn without_pauses(pull: Pull) -> Pull {
        Pull {
            pauses: [Duration::ZERO; 2],
            ..pull
        }
    }

    fn answer(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    async fn fetch_from(answers: Vec<String>) -> (Result<Release, Error>, usize) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&asked);
        tokio::spawn(async move {
            for answer in answers {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    assert_ne!(stream.read_buf(&mut request).await.unwrap(), 0);
                }
                counter.fetch_add(1, Ordering::SeqCst);
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let projects = projects();
        let pull = without_pauses(Pull::resolve(&projects, |_| Some(url.clone())));
        let fetched = pull.fetch(&client().unwrap(), &projects.projects[1]).await;
        (fetched, asked.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn a_broken_connection_a_body_cut_short_and_a_busy_site_are_asked_again() {
        let cut = answer("200 OK", GOOD).replace("}}}", "");
        for broken in [
            [String::new(), cut],
            [
                answer("429 Too Many Requests", ""),
                answer("500 Internal Server Error", ""),
            ],
        ] {
            let mut answers = broken.to_vec();
            answers.push(answer("200 OK", GOOD));
            let (fetched, asked) = fetch_from(answers).await;
            assert_eq!(fetched.unwrap()["en"]["menu.demo"], "Demo");
            assert_eq!(asked, 3);
        }
    }

    #[tokio::test]
    async fn the_third_failure_is_the_error_and_a_lasting_one_is_asked_once() {
        let (fetched, asked) = fetch_from(vec![
            answer("503 Service Unavailable", "first"),
            answer("503 Service Unavailable", "second"),
            answer("503 Service Unavailable", "third"),
            answer("200 OK", GOOD),
        ])
        .await;
        match fetched.unwrap_err() {
            Error::Answered { status, body, .. } => {
                assert_eq!((status, body.as_str()), (503, "third"));
            }
            other => panic!("expected a refusal, got {other}"),
        }
        assert_eq!(asked, 3);

        for lasting in [
            answer("404 Not Found", "nobody"),
            answer("200 OK", "not JSON"),
            answer("200 OK", "{}"),
        ] {
            let (fetched, asked) = fetch_from(vec![lasting, answer("200 OK", GOOD)]).await;
            assert!(matches!(
                fetched.unwrap_err(),
                Error::Answered { status: 404, .. }
                    | Error::Payload { .. }
                    | Error::Incomplete { .. }
            ));
            assert_eq!(asked, 1);
        }
    }
}
