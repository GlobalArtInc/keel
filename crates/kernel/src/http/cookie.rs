use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header::SET_COOKIE;
use axum::middleware::Next;
use axum::response::Response;
use keel_sdk::system::SessionChange;

use super::auth::{self, SESSION_COOKIE};

const FORMER_SESSION_COOKIE: &str = "__Host-keel_session";
const FORMER_CLEARED: &str =
    "__Host-keel_session=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0";
const ATTRIBUTES: &str = "Path=/; Secure; HttpOnly; SameSite=Lax";
const CLEARED: &str = "Max-Age=0";

pub(super) fn header(change: &SessionChange) -> String {
    match change {
        SessionChange::Set(token) => format!("{SESSION_COOKIE}={}; {ATTRIBUTES}", token.expose()),
        SessionChange::Keep { token, seconds } => format!(
            "{SESSION_COOKIE}={}; {ATTRIBUTES}; Max-Age={seconds}",
            token.expose()
        ),
        SessionChange::Clear => format!("{SESSION_COOKIE}=; {ATTRIBUTES}; {CLEARED}"),
    }
}

pub(super) fn apply(response: &mut Response, change: &SessionChange) {
    match HeaderValue::from_str(&header(change)) {
        Ok(value) => {
            response.headers_mut().insert(SET_COOKIE, value);
        }
        Err(error) => tracing::error!(error = %error, "the session cookie is not a header value"),
    }
}

pub(super) async fn clear_former(request: Request, next: Next) -> Response {
    let is_carried = auth::cookie_named(request.headers(), FORMER_SESSION_COOKIE).is_some();
    let mut response = next.run(request).await;
    if is_carried {
        response
            .headers_mut()
            .append(SET_COOKIE, HeaderValue::from_static(FORMER_CLEARED));
    }
    response
}

#[cfg(test)]
mod tests {
    use keel_sdk::Secret;

    use super::*;

    #[test]
    fn a_set_carries_no_age_a_kept_one_its_seconds_and_a_clear_expires_the_same_cookie() {
        assert_eq!(
            header(&SessionChange::Set(Secret::new("ks_abc"))),
            "__Host-Http-keel_session=ks_abc; Path=/; Secure; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            header(&SessionChange::Keep {
                token: Secret::new("ks_abc"),
                seconds: 7_776_000,
            }),
            "__Host-Http-keel_session=ks_abc; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=7776000"
        );
        assert_eq!(
            header(&SessionChange::Clear),
            "__Host-Http-keel_session=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0"
        );
    }
}
