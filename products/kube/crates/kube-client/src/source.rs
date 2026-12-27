use std::borrow::Cow;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::address::{Name, Namespace, Path, Resource, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::model::{Condition, holds};
use crate::ownership::{self, Owner, RawApplication, Tool};

const KUSTOMIZATIONS: Resource =
    Resource::new("kustomize.toolkit.fluxcd.io", "v1", "kustomizations");
const HELM_RELEASES: Resource = Resource::new("helm.toolkit.fluxcd.io", "v2", "helmreleases");
const APPLICATIONS: Resource = Resource::new("argoproj.io", "v1alpha1", "applications");
const FLUX_SOURCES: &str = "source.toolkit.fluxcd.io";
const ARGO_NAMESPACE: &str = "argocd";
const HOST_CAP: usize = 253;
const PORT_CAP: usize = 5;
const SCHEMES: [&str; 5] = ["https", "http", "ssh", "git", "oci"];
const MARK: &str = "://";
const PLAIN: &str = "https://";
const HIDDEN: char = '…';
const AFTER_ADDRESS: [char; 11] = [',', '.', ';', ':', '!', ')', '}', '>', '"', '\'', '`'];
const BETWEEN_ADDRESSES: [char; 2] = [',', '|'];
const DIGEST_LEAST: usize = 40;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Source {
    pub address: Option<String>,
    pub path: Option<String>,
    pub reference: Option<String>,
    pub revision: Option<String>,
    pub interval: Option<Duration>,
    pub checked_at: Option<DateTime<Utc>>,
    pub ready: Option<bool>,
    pub outside: Option<Namespace>,
}

#[derive(Deserialize)]
struct Flux {
    spec: Option<FluxSpec>,
    status: Option<FluxStatus>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FluxSpec {
    interval: Option<String>,
    path: Option<String>,
    source_ref: Option<Link>,
    chart_ref: Option<Link>,
    chart: Option<Chart>,
}

#[derive(Deserialize)]
struct Chart {
    spec: Option<ChartSpec>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChartSpec {
    chart: Option<String>,
    version: Option<String>,
    source_ref: Option<Link>,
}

#[derive(Deserialize)]
struct Link {
    kind: Option<String>,
    name: Option<String>,
    namespace: Option<String>,
}

struct Linked {
    plural: &'static str,
    versions: &'static [&'static str],
    namespace: Namespace,
    name: Name,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FluxStatus {
    conditions: Option<Vec<Condition>>,
    last_applied_revision: Option<String>,
    last_attempted_revision: Option<String>,
    history: Option<Vec<Applied>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Applied {
    last_reconciled: Option<DateTime<Utc>>,
    chart_version: Option<String>,
}

#[derive(Deserialize)]
struct Repository {
    spec: Option<RepositorySpec>,
}

#[derive(Deserialize)]
struct RepositorySpec {
    url: Option<String>,
    r#ref: Option<Reference>,
}

#[derive(Deserialize)]
struct Reference {
    commit: Option<String>,
    digest: Option<String>,
    name: Option<String>,
    semver: Option<String>,
    tag: Option<String>,
    branch: Option<String>,
}

#[derive(Deserialize)]
struct Application {
    spec: Option<ApplicationSpec>,
    status: Option<ApplicationStatus>,
}

#[derive(Deserialize)]
struct ApplicationSpec {
    source: Option<ApplicationSource>,
    sources: Option<Vec<ApplicationSource>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplicationSource {
    #[serde(rename = "repoURL")]
    repository: Option<String>,
    path: Option<String>,
    chart: Option<String>,
    target_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplicationStatus {
    sync: Option<Sync>,
    reconciled_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct Sync {
    status: Option<String>,
    revision: Option<String>,
    revisions: Option<Vec<String>>,
}

impl Client {
    pub async fn applications(
        &self,
        scope: &Scope,
    ) -> Result<Option<Vec<ownership::Application>>, Error> {
        let raw = self
            .wire
            .list_heavy::<RawApplication>(scope, |namespace| Path::of(APPLICATIONS, namespace))
            .await;
        let raw = match raw {
            Err(Error::NotFound { .. }) => None,
            raw => Some(raw?),
        };
        Ok(raw.map(|raw| raw.into_iter().map(RawApplication::read).collect()))
    }

    pub async fn managed_by(&self, owner: &Owner, reads: &Scope) -> Result<Option<Source>, Error> {
        let namespace = match (&owner.namespace, owner.tool) {
            (Some(namespace), _) => namespace.as_str(),
            (None, Tool::ArgoApplication) => ARGO_NAMESPACE,
            (None, _) => return Ok(None),
        };
        let (Ok(namespace), Ok(name)) = (Namespace::parse(namespace), Name::parse(&owner.name))
        else {
            return Ok(None);
        };
        if !reads.covers(&namespace) {
            return Ok(Some(Source {
                outside: Some(namespace),
                ..Source::default()
            }));
        }
        let resource = match owner.tool {
            Tool::FluxKustomization => KUSTOMIZATIONS,
            Tool::FluxRelease => HELM_RELEASES,
            Tool::ArgoApplication => APPLICATIONS,
        };
        let path = Path::of(resource, Some(&namespace)).name(&name);
        if owner.tool == Tool::ArgoApplication {
            let found: Option<Application> = self.wire.read_if_allowed(path).await?;
            return Ok(found.map(Source::from));
        }
        match self.wire.read_if_allowed::<Flux>(path).await? {
            Some(found) => self.flux(found, &namespace, reads).await.map(Some),
            None => Ok(None),
        }
    }

    async fn flux(&self, found: Flux, home: &Namespace, reads: &Scope) -> Result<Source, Error> {
        let spec = found.spec.unwrap_or_default();
        let status = found.status.unwrap_or_default();
        let chart = spec.chart.and_then(|chart| chart.spec);
        let (chart, version, chart_source) = chart
            .map(|chart| (chart.chart, chart.version, chart.source_ref))
            .unwrap_or_default();
        let link = spec.source_ref.or(spec.chart_ref).or(chart_source);
        let (repository, outside) = match link.and_then(|link| link.of(home)) {
            Some(linked) if !reads.covers(&linked.namespace) => (None, Some(linked.namespace)),
            Some(linked) => (self.repository(&linked).await?, None),
            None => (None, None),
        };
        let (url, reference) = repository
            .map(|repository| (repository.url, repository.r#ref))
            .unwrap_or_default();
        let ready = status
            .conditions
            .as_deref()
            .map(|conditions| holds(Some(conditions), "Ready"));
        let history = status.history.unwrap_or_default();
        Ok(Source {
            address: url.as_deref().and_then(shown_address),
            path: spec.path.or(chart),
            reference: if outside.is_some() {
                None
            } else {
                version.or_else(|| reference?.text())
            },
            revision: status
                .last_applied_revision
                .or_else(|| history.first()?.chart_version.clone())
                .or(status.last_attempted_revision),
            interval: spec.interval.as_deref().and_then(interval),
            checked_at: history.iter().filter_map(|seen| seen.last_reconciled).max(),
            ready,
            outside,
        })
    }

    async fn repository(&self, linked: &Linked) -> Result<Option<RepositorySpec>, Error> {
        for version in linked.versions {
            let resource = Resource::new(FLUX_SOURCES, version, linked.plural);
            let path = Path::of(resource, Some(&linked.namespace)).name(&linked.name);
            if let Some(found) = self.wire.read_if_allowed::<Repository>(path).await? {
                return Ok(found.spec);
            }
        }
        Ok(None)
    }
}

impl Link {
    fn of(self, home: &Namespace) -> Option<Linked> {
        let (plural, versions): (_, &[&'static str]) = match self.kind.as_deref() {
            Some("GitRepository") => ("gitrepositories", &["v1"]),
            Some("HelmRepository") => ("helmrepositories", &["v1"]),
            Some("OCIRepository") => ("ocirepositories", &["v1", "v1beta2"]),
            _ => return None,
        };
        let namespace = match self.namespace.as_deref().filter(|text| !text.is_empty()) {
            None => home.clone(),
            Some(text) => Namespace::parse(text).ok()?,
        };
        Some(Linked {
            plural,
            versions,
            namespace,
            name: Name::parse(self.name.as_deref().unwrap_or_default()).ok()?,
        })
    }
}

impl Reference {
    fn text(self) -> Option<String> {
        self.commit
            .or(self.digest)
            .or(self.name)
            .or(self.semver)
            .or(self.tag)
            .or(self.branch)
    }
}

impl From<Application> for Source {
    fn from(found: Application) -> Self {
        let source = found
            .spec
            .and_then(|spec| spec.source.or_else(|| spec.sources?.into_iter().next()));
        let (sync, checked_at) = found
            .status
            .map(|status| (status.sync, status.reconciled_at))
            .unwrap_or_default();
        let (state, revision) = sync
            .map(|sync| {
                let revision = sync
                    .revision
                    .filter(|revision| !revision.is_empty())
                    .or_else(|| sync.revisions?.into_iter().next());
                (sync.status, revision)
            })
            .unwrap_or_default();
        let ready = state.map(|state| state == "Synced");
        let Some(source) = source else {
            return Self {
                revision,
                checked_at,
                ready,
                ..Self::default()
            };
        };
        Self {
            address: source.repository.as_deref().and_then(shown_address),
            path: source.path.or(source.chart),
            reference: source.target_revision,
            revision,
            interval: None,
            checked_at,
            ready,
            outside: None,
        }
    }
}

pub fn shown_address(text: &str) -> Option<String> {
    let text = text.trim();
    let (text, tail) = text.split_at(text.find(['?', '#']).unwrap_or(text.len()));
    if tail.contains('@') {
        return None;
    }
    let (scheme, rest) = match text.split_once("://") {
        Some((scheme, rest)) if SCHEMES.contains(&scheme) => (Some(scheme), rest),
        Some(_) => return None,
        None => (None, text),
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let foreign = |sign: char| sign.is_control() || sign.is_whitespace() || sign == '\\';
    if path.contains('@') || rest.contains(foreign) {
        return None;
    }
    let (login, host) = match authority.rsplit_once('@') {
        Some((_, host)) => (true, host),
        None => (false, authority),
    };
    let (scheme, host, path) = match scheme {
        Some(scheme) => (scheme, host, path.to_owned()),
        None if login => {
            let (host, first) = host.split_once(':')?;
            ("ssh", host, format!("/{first}{path}"))
        }
        None => ("oci", host, path.to_owned()),
    };
    is_host(host).then(|| format!("{scheme}://{host}{path}"))
}

pub fn shown_host(text: &str) -> Option<String> {
    let shown = shown_address(&format!("{PLAIN}{text}"))?;
    shown.strip_prefix(PLAIN).map(str::to_owned)
}

pub fn without_logins(text: &str) -> Cow<'_, str> {
    if !text.contains(MARK) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len());
    let mut unclosed = [false; 2];
    let mut rest = text;
    while let Some(place) = rest.find(MARK) {
        let (before, after) = rest.split_at(place + MARK.len());
        shown.push_str(before);
        let quoted = opened(&before[..place]).map(|is_escaped| {
            let unclosed = &mut unclosed[usize::from(is_escaped)];
            let end = (!*unclosed).then(|| closed(after, is_escaped)).flatten();
            *unclosed |= end.is_none();
            end
        });
        let is_torn = quoted == Some(None);
        let whole = match quoted.flatten().map(|end| &after[..end]) {
            Some(inside) if inside.contains('@') => inside,
            Some(inside) => first_address(inside),
            None if is_torn => after.split(char::is_whitespace).next().unwrap_or(after),
            None => first_address(after),
        };
        let next = &after[whole.len()..];
        if let Some(end) = spilled(next) {
            shown.push(HIDDEN);
            rest = &next[end..];
            continue;
        }
        let address = trimmed(whole);
        match bare(address).filter(|_| !is_torn) {
            Some(bare) => shown.push_str(&bare),
            None => shown.push(HIDDEN),
        }
        shown.push_str(&whole[address.len()..]);
        rest = next;
    }
    shown.push_str(rest);
    Cow::Owned(shown)
}

fn before_scheme(text: &str) -> &str {
    text.trim_end_matches(|sign: char| {
        sign.is_ascii_alphanumeric() || matches!(sign, '+' | '-' | '.')
    })
}

fn first_address(text: &str) -> &str {
    let mut from = 0;
    loop {
        let mark = text[from..].find(MARK).map(|place| from + place);
        let until = mark.unwrap_or(text.len());
        if let Some(place) = text[from..until].find(char::is_whitespace) {
            return &text[..from + place];
        }
        let Some(mark) = mark else {
            return text;
        };
        let before = before_scheme(&text[..mark]);
        if before.len() < mark
            && let Some(address) = before.strip_suffix(BETWEEN_ADDRESSES)
        {
            return address;
        }
        from = mark + MARK.len();
    }
}

fn spilled(after: &str) -> Option<usize> {
    let before = after
        .find(MARK)
        .map_or(after, |mark| before_scheme(&after[..mark]));
    let line = before.split(['\n', '\r']).next()?;
    let (place, _) = line.rmatch_indices('@').find(|(place, _)| {
        let is_foreign = |sign: char| !sign.is_ascii_alphanumeric() && sign != ':';
        let digest = line[place + 1..].split(is_foreign).next();
        let digest = digest.unwrap_or_default().trim_end_matches(':');
        digest.len() <= DIGEST_LEAST || !is_digest(digest)
    })?;
    let word = line[place..].split(char::is_whitespace).next()?;
    Some(place + word.trim_end_matches(AFTER_ADDRESS).len())
}

fn trimmed(whole: &str) -> &str {
    let closings = whole.matches(']').count();
    let mut unpaired = closings.saturating_sub(whole.matches('[').count());
    let mut address = whole.trim_end_matches(AFTER_ADDRESS);
    while unpaired > 0
        && let Some(shorter) = address.strip_suffix(']')
    {
        address = shorter.trim_end_matches(AFTER_ADDRESS);
        unpaired -= 1;
    }
    address
}

fn opened(before: &str) -> Option<bool> {
    let before = before_scheme(before).strip_suffix('"')?;
    Some(before.ends_with('\\'))
}

fn closed(text: &str, is_escaped: bool) -> Option<usize> {
    let mut is_after_slash = false;
    for (place, sign) in text.char_indices() {
        if sign == '"' && is_after_slash == is_escaped {
            return Some(place - usize::from(is_escaped));
        }
        is_after_slash = sign == '\\' && !is_after_slash;
    }
    None
}

fn bare(address: &str) -> Option<String> {
    if address.is_empty() {
        return Some(String::new());
    }
    let path = address.find('/').map_or("", |start| &address[start..]);
    let digest = path
        .rfind('@')
        .map(|start| &path[start..])
        .filter(|digest| is_digest(&digest[1..]))
        .unwrap_or_default();
    let address = &address[..address.len() - digest.len()];
    if address.starts_with('/') && !address.contains('@') {
        let end = address.find(['?', '#']).unwrap_or(address.len());
        return Some(address[..end].to_owned() + digest);
    }
    Some(shown_host(address)? + digest)
}

fn is_digest(text: &str) -> bool {
    text.split_once(':').is_some_and(|(kind, sum)| {
        kind.starts_with("sha")
            && kind.bytes().all(|sign| sign.is_ascii_alphanumeric())
            && !sum.is_empty()
            && sum.bytes().all(|sign| sign.is_ascii_hexdigit())
    })
}

fn is_host(text: &str) -> bool {
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) if !text.ends_with(']') => (host, port),
        _ => (text, ""),
    };
    let is_literal = host.starts_with('[') && host.ends_with(']');
    let is_port = port.len() <= PORT_CAP && port.bytes().all(|sign| sign.is_ascii_digit());
    let is_named = !host.is_empty() && host.len() <= HOST_CAP && !host.contains(HIDDEN);
    is_named && is_port && (is_literal || !host.contains(':'))
}

fn interval(text: &str) -> Option<Duration> {
    let mut rest = text;
    let mut total = 0.0;
    while !rest.is_empty() {
        let digits = rest.find(|sign: char| !sign.is_ascii_digit() && sign != '.')?;
        let amount: f64 = rest[..digits].parse().ok()?;
        let unit_end = rest[digits..]
            .find(|sign: char| sign.is_ascii_digit())
            .map_or(rest.len(), |end| digits + end);
        total += amount
            * match &rest[digits..unit_end] {
                "h" => 3600.0,
                "m" => 60.0,
                "s" => 1.0,
                "ms" => 1e-3,
                "us" | "\u{b5}s" => 1e-6,
                "ns" => 1e-9,
                _ => return None,
            };
        rest = &rest[unit_end..];
    }
    Duration::try_from_secs_f64(total)
        .ok()
        .filter(|interval| !interval.is_zero())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_never_carries_a_login_or_a_password() {
        for (text, expected) in [
            (
                "https://git.example.com/platform/clusters",
                Some("https://git.example.com/platform/clusters"),
            ),
            (
                "https://robot:hunter2@git.example.com/platform/clusters.git",
                Some("https://git.example.com/platform/clusters.git"),
            ),
            (
                "https://robot:hun@ter2@git.example.com:8443/a?token=hunter2#hunter2",
                Some("https://git.example.com:8443/a"),
            ),
            (
                "ssh://git@github.com/org/repo",
                Some("ssh://github.com/org/repo"),
            ),
            (
                "git@github.com:org/repo.git",
                Some("ssh://github.com/org/repo.git"),
            ),
            (
                "registry.example.com/charts",
                Some("oci://registry.example.com/charts"),
            ),
            ("https://robot:hun#ter2@git.example.com/a", None),
            ("https://robot:hun?ter2@git.example.com/a", None),
            ("robot:hunter2@git.example.com/org/repo", None),
            ("x@javascript:alert(1)", Some("ssh://javascript/alert(1)")),
            ("https://robot:hun/ter2@git.example.com/a", None),
            ("https://robot:hunter2@", None),
            ("https://robot:hunter2", None),
            ("https://robot:hunter2]", None),
            (
                "https://[2001:db8::1]:8443/a",
                Some("https://[2001:db8::1]:8443/a"),
            ),
            ("javascript://git.example.com/%0aalert(1)", None),
            ("https://git.example.com/a b", None),
            ("", None),
        ] {
            assert_eq!(shown_address(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn a_host_is_shown_without_a_login_and_without_a_scheme_of_its_own() {
        for (text, expected) in [
            ("minio.example.com:9000", Some("minio.example.com:9000")),
            ("robot:hunter2@minio:9000", Some("minio:9000")),
            ("robot:hunter2", None),
        ] {
            assert_eq!(shown_host(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn an_address_in_a_message_loses_its_login_and_the_words_around_it_stay() {
        let sum = "0123456789abcdef".repeat(4);
        let pinned = format!("pulled oci://ghcr.io/org/app@sha256:{sum}.");
        let after = format!("https://ghcr.io has no app@sha256:{sum}: gone");
        for (text, expected) in [
            ("no address: a@b", "no address: a@b"),
            (r#"no "https://" in it"#, r#"no "https://" in it"#),
            (
                r#"Get "https://robot:hun@ter2@git.example.com/a?token=hunter2": denied"#,
                r#"Get "https://git.example.com/a": denied"#,
            ),
            (
                "tried https://hunter2@one.example.com, amqp://robot:hunter2@two:5672/x; failed",
                "tried https://one.example.com, amqp://two:5672/x; failed",
            ),
            (
                r#"error="Get \"https://robot:hunter2@a\": denied""#,
                r#"error="Get \"https://a\": denied""#,
            ),
            (
                r#"parse "https://robot:hun ter2@git.example.com": invalid"#,
                r#"parse "https://…": invalid"#,
            ),
            ("at https://robot:hun/ter2@git.example.com", "at https://…"),
            (r#"Get "https://hunter2"#, r#"Get "https://…"#),
            (
                "via https://a.example.com/https://robot:hunter2@b",
                "via https://…",
            ),
            (
                "dial unix:///run/keel.sock: refused",
                "dial unix:///run/keel.sock: refused",
            ),
            (pinned.as_str(), pinned.as_str()),
            (
                "endpoints https://10.0.0.1:2379,https://10.0.0.2:2379",
                "endpoints https://10.0.0.1:2379,https://10.0.0.2:2379",
            ),
            (
                "tried https://one:80|https://robot:hunter2@two:80",
                "tried https://one:80|https://two:80",
            ),
            ("[https://10.0.0.1:2379]", "[https://10.0.0.1:2379]"),
            ("[https://robot:hunter2@[::1]:80]", "[https://[::1]:80]"),
            (
                r#"msg="https://host:8080/v2 is unreachable""#,
                r#"msg="https://host:8080/v2 is unreachable""#,
            ),
            (
                "clone https://robot:12 34secret@git.example.com/a: denied",
                "clone https://…: denied",
            ),
            (
                "dial amqp://robot:S3cretPw ord@mq, https://one is up",
                "dial amqp://…, https://one is up",
            ),
            (r#"Get "https://robot:12 34secret@git"#, r#"Get "https://…"#),
            ("https://one is up\nask a@b", "https://one is up\nask a@b"),
            (after.as_str(), after.as_str()),
        ] {
            let shown = without_logins(text);
            assert_eq!(shown, expected, "{text}");
            assert_eq!(without_logins(&shown), expected, "{text}");
        }
    }

    #[test]
    fn intervals_read_the_durations_of_go() {
        for (text, expected) in [
            ("10m0s", Some(600)),
            ("1h", Some(3600)),
            ("1h30m", Some(5400)),
            ("1.5h", Some(5400)),
            ("0s", None),
            ("", None),
            ("10", None),
            ("10x", None),
            ("-5m", None),
        ] {
            assert_eq!(interval(text), expected.map(Duration::from_secs), "{text}");
        }
    }
}
