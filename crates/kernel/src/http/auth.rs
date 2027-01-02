use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{FromRequestParts, RawPathParams, Request, State};
use axum::http::header::{
    ACCEPT_LANGUAGE, AUTHORIZATION, CONTENT_TYPE, COOKIE, ORIGIN, USER_AGENT,
};
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, Method};
use axum::middleware::Next;
use axum::response::Response;
use chrono_tz::Tz;
use ipnet::IpNet;
use keel_sdk::runtime::Db;
use keel_sdk::system::{
    Authenticated, Client, Credential, OnBehalf, PreferenceSource, Preferences, SessionChange,
};
use keel_sdk::{KeelError, Secret};
use keel_types::{ErrorCode, Id, Level, Principal, Scope, Via};

use super::Shared;
use super::cookie;
use super::live::{Live, Resolvers};
use super::proxy;
use super::raw::{self, MULTIPART, Takes};
use super::reply;
use crate::grants;
use crate::loader::REQUIRED_LANGUAGE;
use crate::registry::Registry;

pub const SESSION_COOKIE: &str = "__Host-Http-keel_session";
pub const GUEST_LOGIN: &str = "guest";
pub const ON_BEHALF_OF: &str = "x-keel-on-behalf-of";
pub const ON_BEHALF_REFUSED: &str = "keel.error.on_behalf";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Zone(pub(super) Option<Tz>);

#[derive(Clone, Debug)]
pub(super) struct Caller {
    pub(super) request_id: String,
    pub(super) principal: Principal,
    pub(super) client: Client,
    pub(super) zone: Zone,
}

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let request_id = reply::request_id_in(&parts.extensions);
        let (Some(principal), Some(client)) = (
            parts.extensions.get::<Principal>().cloned(),
            parts.extensions.get::<Client>().cloned(),
        ) else {
            return Err(reply::error(
                KeelError::internal("keel.error.unauthenticated_route"),
                &request_id,
            ));
        };
        Ok(Self {
            request_id,
            principal,
            client,
            zone: parts.extensions.get::<Zone>().copied().unwrap_or_default(),
        })
    }
}

const SEC_FETCH_SITE: &str = "sec-fetch-site";
const SEC_FETCH_MODE: &str = "sec-fetch-mode";
const SEC_FETCH_DEST: &str = "sec-fetch-dest";
const CROSS_SITE: &str = "cross-site";
const SAME_SITE: &str = "same-site";
const NAVIGATE: &str = "navigate";
const NO_CORS: &str = "no-cors";
const DOCUMENT: &str = "document";
const REPORT: &str = "report";
const UNSCRIPTED_TYPES: [&str; 5] = [
    "application/csp-report",
    "application/reports+json",
    "application/x-www-form-urlencoded",
    "text/ping",
    "text/plain",
];
const BEARER: &str = "bearer ";

pub fn guest(lang: &str) -> Principal {
    Principal {
        id: Id::ROOT_ACCOUNT,
        login: GUEST_LOGIN.to_owned(),
        level: Level::Guest,
        account_id: Id::ROOT_ACCOUNT,
        role: String::new(),
        actor: None,
        scope: Scope::Full,
        assistant: None,
        via: Via::Http,
        external_id: None,
        origin: None,
        lang: lang.to_owned(),
        grants: BTreeMap::new(),
    }
}

pub(super) async fn authenticate(
    State(state): State<Arc<Shared>>,
    live: Live,
    path: Result<RawPathParams, RawPathParamsRejection>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = reply::request_id_in(request.extensions());
    let headers = request.headers();
    let credential = credential(headers);
    let on_behalf = on_behalf(headers);
    let trusted = &state.options.trusted_proxies;
    let trusted_peer = proxy::is_trusted(proxy::peer(request.extensions()), trusted);
    let authority = proxy::authority(headers, request.uri(), trusted_peer);
    let takes = path.map_or(Takes::Parameters, |path| raw::takes(&live, &path));
    let delivered = credential.is_none() && takes == Takes::Anything;
    if !matches!(credential, Some(Credential::Bearer(_)))
        && (cross_site(request.method(), headers, authority)
            || (!delivered && unscripted(request.method(), headers, takes)))
    {
        return reply::error(KeelError::forbidden("keel.error.cross_site"), &request_id);
    }
    let mut client = client(headers, request.extensions(), trusted);
    if on_behalf.is_none() {
        client.arrival = proxy::arrival(headers, request.extensions(), trusted, authority);
    }
    let Identified {
        principal,
        client,
        zone,
    } = match credential {
        Some(credential) => {
            let db = Db::from_connection(state.db.clone());
            match identify(&live, &credential, on_behalf.as_deref(), client, &db).await {
                Ok(identified) => identified,
                Err(Unidentified::Unread(error)) => return reply::error(error, &request_id),
                Err(Unidentified::Refused(error)) => {
                    let stale = matches!(credential, Credential::Session(_))
                        && error.code() == ErrorCode::Unauthenticated;
                    let mut response = reply::error(error, &request_id);
                    if stale {
                        cookie::apply(&mut response, &SessionChange::Clear);
                    }
                    return response;
                }
            }
        }
        None if on_behalf.is_some() => {
            return reply::error(KeelError::forbidden(ON_BEHALF_REFUSED), &request_id);
        }
        None => Identified {
            principal: guest(&accept_language(headers, &live.registry)),
            client,
            zone: Zone::default(),
        },
    };
    request.extensions_mut().insert(principal);
    request.extensions_mut().insert(client);
    request.extensions_mut().insert(zone);
    next.run(request).await
}

#[derive(Debug)]
pub(super) struct Identified {
    pub(super) principal: Principal,
    pub(super) client: Client,
    pub(super) zone: Zone,
}

#[derive(Debug)]
pub(super) enum Unidentified {
    Refused(KeelError),
    Unread(KeelError),
}

pub(super) async fn identify(
    live: &Live,
    credential: &Credential,
    on_behalf: Option<&str>,
    mut client: Client,
    db: &Db,
) -> Result<Identified, Unidentified> {
    let Authenticated {
        mut principal,
        session,
        token,
    } = resolve(&live.resolvers, credential, on_behalf, &client, db)
        .await
        .map_err(Unidentified::Refused)?;
    client.session = session;
    client.token = token;
    let preferred = preferences(&live.registry, &principal, db)
        .await
        .map_err(Unidentified::Unread)?;
    let zone = overlay(&live.registry, &mut principal, preferred);
    grants::overlay(&live.registry, &mut principal, db)
        .await
        .map_err(Unidentified::Unread)?;
    Ok(Identified {
        principal,
        client,
        zone,
    })
}

async fn preferences(
    registry: &Registry,
    principal: &Principal,
    db: &Db,
) -> Result<Preferences, KeelError> {
    if principal.level == Level::Guest || principal.level >= Level::Owner {
        return Ok(Preferences::default());
    }
    match registry.services().get::<dyn PreferenceSource>() {
        Some(source) => source.preferences(principal.id, db).await,
        None => Ok(Preferences::default()),
    }
}

pub(super) fn overlay(
    registry: &Registry,
    principal: &mut Principal,
    preferred: Preferences,
) -> Zone {
    if let Some(lang) = preferred.lang
        && registry.i18n(&lang).is_some()
    {
        principal.lang = lang;
    }
    Zone(preferred.tz.and_then(|name| name.parse::<Tz>().ok()))
}

pub(super) async fn resolve(
    resolvers: &Resolvers,
    credential: &Credential,
    on_behalf: Option<&str>,
    client: &Client,
    db: &Db,
) -> Result<Authenticated, KeelError> {
    for authenticator in resolvers.authenticators.iter() {
        if let Some(authenticated) = authenticator.authenticate(credential, client, db).await? {
            return match on_behalf {
                Some(header) => delegate(&resolvers.delegates, authenticated, header, db).await,
                None => Ok(authenticated),
            };
        }
    }
    Err(KeelError::unauthenticated("keel.error.unauthenticated"))
}

async fn delegate(
    delegates: &[Arc<dyn OnBehalf>],
    authenticated: Authenticated,
    header: &str,
    db: &Db,
) -> Result<Authenticated, KeelError> {
    for delegate in delegates {
        if let Some(principal) = delegate
            .act_for(&authenticated.principal, header, db)
            .await?
        {
            return Ok(Authenticated {
                principal,
                session: authenticated.session,
                token: authenticated.token,
            });
        }
    }
    Err(KeelError::forbidden(ON_BEHALF_REFUSED))
}

#[derive(Debug)]
pub(super) enum Standing {
    Same(Box<Principal>),
    Another,
    Refused(KeelError),
    Unread(KeelError),
}

pub(super) async fn resolve_again(
    resolvers: &Resolvers,
    credential: &Credential,
    on_behalf: Option<&str>,
    client: &Client,
    known: &Principal,
    db: &Db,
) -> Standing {
    standing(
        resolve(resolvers, credential, on_behalf, client, db)
            .await
            .map(|authenticated| authenticated.principal),
        known,
    )
}

fn standing(answer: Result<Principal, KeelError>, known: &Principal) -> Standing {
    match answer {
        Ok(principal) if principal.id == known.id => Standing::Same(Box::new(principal)),
        Ok(_) => Standing::Another,
        Err(error) if error.code() == ErrorCode::Forbidden && entered(known) => Standing::Another,
        Err(error) if refuses(&error) => Standing::Refused(error),
        Err(error) => Standing::Unread(error),
    }
}

fn entered(principal: &Principal) -> bool {
    principal
        .actor
        .as_ref()
        .is_some_and(|actor| actor.via == Via::Su)
}

pub(super) fn refuses(error: &KeelError) -> bool {
    matches!(
        error.code(),
        ErrorCode::Unauthenticated | ErrorCode::Forbidden | ErrorCode::NotFound
    )
}

pub(super) fn on_behalf(headers: &HeaderMap) -> Option<String> {
    let values: Vec<String> = headers
        .get_all(ON_BEHALF_OF)
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

pub(super) fn client(headers: &HeaderMap, extensions: &Extensions, trusted: &[IpNet]) -> Client {
    let peer = proxy::peer(extensions);
    let ip = if proxy::is_trusted(peer, trusted) {
        proxy::forwarded_for(headers, trusted).or(peer)
    } else {
        peer
    };
    Client {
        ip,
        user_agent: headers
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|agent| !agent.is_empty())
            .map(str::to_owned),
        session: None,
        token: None,
        arrival: None,
    }
}

pub(super) fn credential(headers: &HeaderMap) -> Option<Credential> {
    if let Some(token) = bearer(headers) {
        return Some(Credential::Bearer(Secret::new(token)));
    }
    session_cookie(headers).map(|value| Credential::Session(Secret::new(value)))
}

pub(super) fn assistant_credential(headers: &HeaderMap) -> Option<Credential> {
    bearer(headers).map(|token| Credential::Assistant(Secret::new(token)))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let scheme = value.get(..BEARER.len())?;
    if !scheme.eq_ignore_ascii_case(BEARER) {
        return None;
    }
    let token = value[BEARER.len()..].trim();
    (!token.is_empty()).then_some(token)
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    cookie_named(headers, SESSION_COOKIE).filter(|value| !value.is_empty())
}

pub(super) fn cookie_named<'a>(headers: &'a HeaderMap, wanted: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == wanted)
        .map(|(_, value)| value.trim())
}

pub(super) fn cross_site(method: &Method, headers: &HeaderMap, authority: Option<&str>) -> bool {
    if lists(headers, SEC_FETCH_SITE, CROSS_SITE)
        || (lists(headers, SEC_FETCH_SITE, SAME_SITE) && !top_level_navigation(method, headers))
    {
        return true;
    }
    match headers.get(ORIGIN).and_then(|value| value.to_str().ok()) {
        Some(origin) => !origin_matches(origin, authority),
        None => false,
    }
}

fn unscripted(method: &Method, headers: &HeaderMap, takes: Takes) -> bool {
    if *method == Method::GET || *method == Method::HEAD {
        return false;
    }
    let typed = |kind: &str| lists(headers, CONTENT_TYPE.as_str(), kind);
    lists(headers, SEC_FETCH_DEST, REPORT)
        || lists(headers, SEC_FETCH_MODE, NAVIGATE)
        || lists(headers, SEC_FETCH_MODE, NO_CORS)
        || UNSCRIPTED_TYPES.into_iter().any(typed)
        || (takes != Takes::Files && typed(MULTIPART))
}

fn lists(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .filter_map(|member| member.split(|byte| *byte == b';').next())
        .any(|member| {
            member
                .trim_ascii()
                .eq_ignore_ascii_case(expected.as_bytes())
        })
}

fn top_level_navigation(method: &Method, headers: &HeaderMap) -> bool {
    (*method == Method::GET || *method == Method::HEAD)
        && says_only(headers, SEC_FETCH_MODE, NAVIGATE)
        && says_only(headers, SEC_FETCH_DEST, DOCUMENT)
}

fn says_only(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    let mut values = headers.get_all(name).iter();
    values
        .next()
        .is_some_and(|value| value.as_bytes() == expected.as_bytes())
        && values.next().is_none()
}

fn origin_matches(origin: &str, host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    let authority = origin
        .split_once("://")
        .map_or(origin, |(_, authority)| authority)
        .trim_end_matches('/');
    authority.eq_ignore_ascii_case(host.trim())
}

pub(super) fn accept_language(headers: &HeaderMap, registry: &Registry) -> String {
    headers
        .get(ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .into_iter()
        .flat_map(|value| value.split(','))
        .filter_map(|range| range.split(';').next())
        .map(|tag| tag.trim().to_ascii_lowercase())
        .filter_map(|tag| tag.split('-').next().map(str::to_owned))
        .find(|lang| registry.i18n(lang).is_some())
        .unwrap_or_else(|| REQUIRED_LANGUAGE.to_owned())
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn a_bearer_token_wins_over_the_session_cookie() {
        let both = headers(&[
            ("authorization", "Bearer kat_1"),
            ("cookie", "__Host-Http-keel_session=ks_1"),
        ]);
        match credential(&both) {
            Some(Credential::Bearer(token)) => assert_eq!(token.expose(), "kat_1"),
            other => panic!("expected a bearer credential, got {other:?}"),
        }
        let cookie = headers(&[("cookie", "theme=dark; __Host-Http-keel_session=ks_2 ; x=1")]);
        match credential(&cookie) {
            Some(Credential::Session(token)) => assert_eq!(token.expose(), "ks_2"),
            other => panic!("expected a session credential, got {other:?}"),
        }
        assert!(credential(&headers(&[("cookie", "theme=dark")])).is_none());
        assert!(credential(&headers(&[("cookie", "__Host-keel_session=ks_3")])).is_none());
        assert!(credential(&headers(&[("authorization", "Basic abc")])).is_none());
        assert!(credential(&headers(&[("authorization", "Bearer ")])).is_none());
        assert!(credential(&headers(&[("authorization", "bearer lower")])).is_some());
    }

    #[test]
    fn a_recheck_ends_a_stream_on_a_refusal_and_keeps_it_through_a_fault() {
        let known = guest("en");
        for refusal in [
            KeelError::unauthenticated("keel.error.unauthenticated"),
            KeelError::forbidden(ON_BEHALF_REFUSED),
            KeelError::not_found("peer.error.customer"),
        ] {
            let standing = standing(Err(refusal), &known);
            assert!(matches!(standing, Standing::Refused(_)), "{standing:?}");
        }
        for fault in [
            KeelError::internal("keel.error.db"),
            KeelError::unavailable("keel.error.unavailable"),
            KeelError::validation("peer.error.header"),
        ] {
            let standing = standing(Err(fault), &known);
            assert!(matches!(standing, Standing::Unread(_)), "{standing:?}");
        }
    }

    #[test]
    fn a_recheck_tells_another_principal_and_the_end_of_a_session_entered_through_su() {
        let own = guest("en");
        let other = Principal {
            id: Id::generate(),
            ..guest("en")
        };
        assert!(matches!(
            standing(Ok(own.clone()), &own),
            Standing::Same(principal) if principal.id == own.id
        ));
        assert!(matches!(
            standing(Ok(other.clone()), &own),
            Standing::Another
        ));
        let acting = |via: Via| Principal {
            actor: Some(Box::new(Principal { via, ..guest("en") })),
            ..other.clone()
        };
        let ended = || Err(KeelError::forbidden("auth.error.su_ended"));
        assert!(matches!(
            standing(ended(), &acting(Via::Su)),
            Standing::Another
        ));
        assert!(matches!(
            standing(ended(), &acting(Via::Peer(Id::ROOT_ACCOUNT))),
            Standing::Refused(_)
        ));
        assert!(matches!(
            standing(
                Err(KeelError::unauthenticated("keel.error.unauthenticated")),
                &acting(Via::Su)
            ),
            Standing::Refused(_)
        ));
    }

    #[test]
    fn the_on_behalf_header_is_passed_on_as_sent_and_repeated_values_are_joined() {
        assert_eq!(on_behalf(&headers(&[])), None);
        assert_eq!(
            on_behalf(&headers(&[(
                "x-keel-on-behalf-of",
                "origin=bill:01J9A; external_id=client-42"
            )]))
            .as_deref(),
            Some("origin=bill:01J9A; external_id=client-42")
        );
        assert_eq!(
            on_behalf(&headers(&[("x-keel-on-behalf-of", "")])).as_deref(),
            Some("")
        );
        assert_eq!(
            on_behalf(&headers(&[
                ("x-keel-on-behalf-of", "origin=bill:01J9A"),
                ("X-Keel-On-Behalf-Of", "external_id=client-42"),
            ]))
            .as_deref(),
            Some("origin=bill:01J9A, external_id=client-42")
        );
        let mut opaque = HeaderMap::new();
        opaque.insert(
            ON_BEHALF_OF,
            HeaderValue::from_bytes(b"origin=b\xffill").expect("an opaque value"),
        );
        assert_eq!(on_behalf(&opaque).as_deref(), Some("origin=b\u{fffd}ill"));
    }

    #[test]
    fn a_request_is_cross_site_when_the_browser_says_so_or_the_origin_is_foreign() {
        let uri = axum::http::Uri::from_static("/api/v1/call/x");
        let refused = |pairs: &[(&'static str, &'static str)]| {
            let map = headers(pairs);
            cross_site(&Method::POST, &map, proxy::authority(&map, &uri, false))
        };
        assert!(refused(&[("origin", "https://evil.example")]));
        assert!(refused(&[("sec-fetch-site", "cross-site")]));
        assert!(!refused(&[("sec-fetch-site", "same-origin")]));
        assert!(refused(&[
            ("host", "panel.example:8443"),
            ("origin", "https://evil.example")
        ]));
        assert!(!refused(&[
            ("host", "panel.example:8443"),
            ("origin", "https://PANEL.example:8443")
        ]));
        assert!(refused(&[("host", "panel.example"), ("origin", "null")]));
        assert!(refused(&[("origin", "https://panel.example")]));
        assert!(!refused(&[("host", "panel.example")]));
        assert!(!refused(&[]));
        assert!(!cross_site(
            &Method::POST,
            &headers(&[("origin", "https://panel.example")]),
            Some("panel.example")
        ));
        let forwarded = headers(&[
            ("host", "upstream.internal:1500"),
            ("x-forwarded-host", "panel.example"),
            ("origin", "https://panel.example"),
        ]);
        assert!(cross_site(
            &Method::POST,
            &forwarded,
            proxy::authority(&forwarded, &uri, false)
        ));
        assert!(!cross_site(
            &Method::POST,
            &forwarded,
            proxy::authority(&forwarded, &uri, true)
        ));
    }

    #[test]
    fn a_neighbouring_name_opens_a_page_alone_and_an_odd_header_opens_nothing() {
        const NAVIGATES: (&str, &str) = ("sec-fetch-mode", "navigate");
        const A_PAGE: (&str, &str) = ("sec-fetch-dest", "document");
        const NEIGHBOUR: (&str, &str) = ("sec-fetch-site", "same-site");
        let refused = |pairs: &[(&'static str, &'static str)]| {
            cross_site(&Method::GET, &headers(pairs), Some("panel.example"))
        };
        for method in [Method::GET, Method::HEAD] {
            let page = headers(&[NEIGHBOUR, NAVIGATES, A_PAGE]);
            assert!(
                !cross_site(&method, &page, Some("panel.example")),
                "{method}"
            );
        }
        assert!(!refused(&[("sec-fetch-site", "none")]));
        assert!(!refused(&[("sec-fetch-site", "elsewhere")]));
        for pairs in [
            &[NEIGHBOUR][..],
            &[NEIGHBOUR, NAVIGATES],
            &[NEIGHBOUR, A_PAGE],
            &[NEIGHBOUR, NAVIGATES, A_PAGE, ("sec-fetch-dest", "iframe")],
            &[NEIGHBOUR, NAVIGATES, ("sec-fetch-mode", "cors"), A_PAGE],
            &[NEIGHBOUR, NAVIGATES, ("sec-fetch-dest", "document, iframe")],
            &[
                NEIGHBOUR,
                NAVIGATES,
                A_PAGE,
                ("origin", "https://site.example"),
            ],
            &[("sec-fetch-site", "cross-site"), NAVIGATES, A_PAGE],
            &[("sec-fetch-site", "same-origin"), NEIGHBOUR],
            &[("sec-fetch-site", "same-origin, Same-Site")],
            &[
                NEIGHBOUR,
                ("sec-fetch-site", "cross-site"),
                NAVIGATES,
                A_PAGE,
            ],
        ] {
            assert!(refused(pairs), "{pairs:?}");
        }
        let mut unreadable = HeaderMap::new();
        unreadable.insert(
            SEC_FETCH_SITE,
            HeaderValue::from_bytes(b"\xff, same-site").expect("an opaque value"),
        );
        assert!(cross_site(&Method::GET, &unreadable, Some("panel.example")));
    }

    #[test]
    fn a_request_a_page_sends_without_a_script_is_told_by_its_type_mode_or_destination() {
        let told = |takes: Takes, pairs: &[(&'static str, &'static str)]| {
            unscripted(&Method::POST, &headers(pairs), takes)
        };
        for pair in [
            ("content-type", "Text/Plain;charset=UTF-8"),
            ("content-type", "application/json, text/plain"),
            ("sec-fetch-mode", "cors, no-cors"),
            ("sec-fetch-dest", "report"),
        ] {
            assert!(told(Takes::Parameters, &[pair]), "{pair:?}");
            assert!(told(Takes::Files, &[pair]), "{pair:?}");
            assert!(
                !unscripted(&Method::GET, &headers(&[pair]), Takes::Parameters),
                "{pair:?}"
            );
        }
        let files = [("content-type", "multipart/form-data; boundary=x")];
        assert!(told(Takes::Parameters, &files));
        assert!(told(Takes::Anything, &files));
        assert!(!told(Takes::Files, &files));
        let scripted = [
            ("content-type", "application/json"),
            ("sec-fetch-mode", "cors"),
            ("sec-fetch-dest", "empty"),
        ];
        assert!(!told(Takes::Parameters, &scripted));
        assert!(!told(Takes::Parameters, &[]));
    }

    #[test]
    fn the_client_is_read_from_the_connection_and_the_user_agent_header() {
        let mut extensions = Extensions::new();
        let bare = client(&headers(&[("user-agent", " probe/1 ")]), &extensions, &[]);
        assert_eq!(bare.ip, None);
        assert_eq!(bare.user_agent.as_deref(), Some("probe/1"));
        assert!(bare.session.is_none());
        assert!(bare.token.is_none());
        let addr: std::net::SocketAddr = "127.0.0.1:4321".parse().expect("an address");
        extensions.insert(axum::extract::ConnectInfo(addr));
        let connected = client(&headers(&[("user-agent", "")]), &extensions, &[]);
        assert_eq!(connected.ip, Some(addr.ip()));
        assert_eq!(connected.user_agent, None);
        let forwarded = headers(&[("x-forwarded-for", "203.0.113.9")]);
        let untrusted = client(&forwarded, &extensions, &[]);
        assert_eq!(untrusted.ip, Some(addr.ip()));
        let trusted: Vec<IpNet> = vec!["127.0.0.0/8".parse().expect("a net")];
        let behind = client(&forwarded, &extensions, &trusted);
        assert_eq!(behind.ip, Some("203.0.113.9".parse().expect("an address")));
        assert_eq!(
            behind.arrival, None,
            "an assistant has no connection of its person"
        );
        let malformed = client(
            &headers(&[("x-forwarded-for", "nowhere")]),
            &extensions,
            &trusted,
        );
        assert_eq!(malformed.ip, Some(addr.ip()));
    }

    #[test]
    fn the_guest_principal_has_no_identity_and_the_guest_level() {
        let guest = guest("ru");
        assert_eq!(guest.level, Level::Guest);
        assert_eq!(guest.login, GUEST_LOGIN);
        assert_eq!(guest.lang, "ru");
        assert_eq!(guest.id, Id::ROOT_ACCOUNT);
        assert!(guest.actor.is_none());
    }
}
