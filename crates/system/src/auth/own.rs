use keel_sdk::prelude::*;
use keel_sdk::system::SecretCipher;
use keel_sdk::types::ErrorCode;

use super::entity::totp::Model as Factor;
use super::functions::session_client;
use super::limits::Lockout;
use super::password::{Passwords, credentials, shared};
use super::totp::functions::{code_required, wrong_code};
use super::{session, totp};

pub const ERROR_OWN_SESSION: &str = "auth.error.own_session";

#[allow(dead_code)]
pub async fn own_session<P>(call: &Call<P>) -> Result<String> {
    let refused = || KeelError::forbidden(ERROR_OWN_SESSION);
    let (_, id_hash) = session_client(call).map_err(|_| refused())?;
    let caller = call.principal().id.to_string();
    let now = call.require::<dyn Clock>()?.now();
    session::resolve_standing(call.db(), &id_hash, now)
        .await?
        .filter(|row| {
            row.principal_id == caller
                && row.kind == session::KIND_SESSION
                && row.link_principal_id.is_none()
                && row.method.is_some()
        })
        .map(|row| row.id_hash)
        .ok_or_else(refused)
}

pub async fn password<P>(
    call: &Call<P>,
    passwords: &Passwords,
    lockout: &Lockout,
    current: Option<&Secret>,
) -> Result<String> {
    let Some(current) = current else {
        return Err(KeelError::validation("auth.error.current_required").field("current"));
    };
    let caller = call.principal();
    let now = call.require::<dyn Clock>()?.now();
    let attempt = lockout.attempt(call, &caller.login, None, now).await?;
    let verified = passwords.current(caller.id, current, call.db()).await;
    if let Err(error) = &verified
        && error.code() == ErrorCode::Unauthenticated
    {
        attempt.failed();
    }
    verified
}

pub async fn second_factor<P>(
    call: &Call<P>,
    lockout: &Lockout,
    factor: &Factor,
    code: &Secret,
) -> Result<()> {
    let caller = call.principal();
    let cipher = call.require::<dyn SecretCipher>()?;
    let now = call.require::<dyn Clock>()?.now();
    let attempt = lockout.attempt(call, &caller.login, None, now).await?;
    let tx = call.tx()?;
    if !totp::redeem(tx, cipher.as_ref(), factor, caller.id, code.expose(), now).await? {
        attempt.failed();
        return Err(wrong_code());
    }
    Ok(())
}

#[allow(dead_code)]
pub async fn confirmed<P>(
    call: &Call<P>,
    passwords: &Passwords,
    lockout: &Lockout,
    current: Option<&Secret>,
    code: Option<&Secret>,
) -> Result<String> {
    let verified = password(call, passwords, lockout, current).await?;
    let (tx, me) = (call.tx()?, call.principal().id);
    if shared(tx, me).await?.as_deref() != Some(verified.as_str()) {
        return Err(credentials());
    }
    if let Some(factor) = totp::confirmed(tx, me).await? {
        let code = code.ok_or_else(code_required)?;
        second_factor(call, lockout, &factor, code).await?;
    }
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use keel_sdk::chrono::Duration;
    use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
    use keel_sdk::system::Client;
    use keel_testkit::{Answer, CallOptions, Harness, Reply, TestHttp, Who, tokio};

    use super::super::limits::LOCKOUT_THRESHOLD;
    use super::super::totp::code::{STEP_SECONDS, code, decode_secret, step_at};
    use super::*;

    const PASSWORD: &str = "correct-horse";

    static PROBE: ModuleDef = ModuleDef {
        id: "probe",
        version: "0.0.0",
        sdk: VERSION,
        requires: &["auth"],
        migrations: None,
        init: probe,
    };

    #[derive(Deserialize, Serialize, JsonSchema)]
    #[serde(crate = "keel_sdk::serde")]
    #[schemars(crate = "keel_sdk::schemars")]
    struct Proof {
        current: Option<Secret>,
        code: Option<Secret>,
    }

    fn probe(r: &mut Registrar) -> Result<()> {
        let passwords = Arc::new(Passwords::new()?);
        let lockout = Arc::new(Lockout::new());
        r.function(
            function::<Proof, String>("probe.session")
                .kind(Kind::Action)
                .level(Level::Service)
                .unowned()
                .handler(|call: Call<Proof>| async move { own_session(&call).await }),
        )
        .function(
            function::<Proof, String>("probe.confirmed")
                .kind(Kind::Action)
                .level(Level::Service)
                .unowned()
                .handler(move |call: Call<Proof>| {
                    let (passwords, lockout) = (passwords.clone(), lockout.clone());
                    async move {
                        let Proof { current, code } = call.params();
                        let (current, code) = (current.as_ref(), code.as_ref());
                        confirmed(&call, &passwords, &lockout, current, code).await
                    }
                }),
        );
        Ok(())
    }

    async fn boot() -> Harness {
        let harness = Harness::new()
            .module(&crate::auth::MODULE)
            .module(&PROBE)
            .boot()
            .await;
        for who in [Who::Reseller, Who::A1] {
            let params = json!({ "principal": harness.principal(who).id, "password": PASSWORD });
            data(harness.call(Who::Owner, "auth.password.set", params).await);
        }
        harness
    }

    fn data(reply: Reply) -> Value {
        reply
            .data()
            .unwrap_or_else(|| panic!("refused: {:?}", reply.error()))
            .clone()
    }

    async fn post(
        http: &TestHttp,
        func: &str,
        credential: Option<(&str, &str)>,
        params: Value,
    ) -> Answer {
        let mut headers = vec![("content-type", "application/json")];
        headers.extend(credential);
        let path = format!("/api/v1/call/{func}");
        http.request("POST", &path, &headers, Some(&params.to_string()))
            .await
    }

    async fn cookie(http: &TestHttp, func: &str, params: Value) -> String {
        let answer = post(http, func, None, params).await;
        answer
            .session_cookie()
            .unwrap_or_else(|| panic!("no session: {}", answer.body))
    }

    async fn refused(http: &TestHttp, credential: (&str, &str)) {
        let answer = post(http, "probe.session", Some(credential), json!({})).await;
        assert_eq!(answer.status, 403, "{}", answer.body);
        assert_eq!(answer.json()["error"]["key"], json!(ERROR_OWN_SESSION));
    }

    #[tokio::test]
    async fn only_a_session_the_person_signed_in_to_is_its_own() {
        let harness = boot().await;
        let http = harness.http().await;
        let params = json!({ "login": Who::Reseller.login(), "password": PASSWORD });
        let signed_in = cookie(&http, "auth.login", params).await;
        let credential = ("cookie", signed_in.as_str());
        let own = post(&http, "probe.session", Some(credential), json!({})).await;
        assert_eq!(own.status, 200, "{}", own.body);
        let (_, secret) = signed_in.split_once('=').expect("a cookie");
        assert_eq!(own.json()["data"], json!(session::hash(secret)));

        let params = json!({ "name": "a token" });
        let minted = post(&http, "auth.token.create", Some(credential), params).await;
        let token = minted.json()["data"]["token"]
            .as_str()
            .map(|token| format!("Bearer {token}"))
            .unwrap_or_else(|| panic!("no token: {}", minted.body));
        refused(&http, ("authorization", &token)).await;

        let a1 = harness.principal(Who::A1).id;
        let params = json!({ "principal": a1, "ttl": 60, "redirect": "/" });
        let issued = data(harness.call(Who::Reseller, "auth.key.issue", params).await);
        let params = json!({ "key": issued["key"] });
        let by_key = cookie(&http, "auth.key.redeem", params).await;
        refused(&http, ("cookie", &by_key)).await;

        let params = json!({ "principal": a1 });
        let entered = post(&http, "auth.su", Some(credential), params).await;
        assert_eq!(entered.status, 200, "{}", entered.body);
        refused(&http, credential).await;
        let left = post(&http, "auth.su.exit", Some(credential), json!({})).await;
        assert_eq!(left.status, 200, "{}", left.body);

        let id_hash = session::hash(secret);
        let through = async |session: Option<&str>| {
            let client = Client {
                ip: None,
                user_agent: None,
                session: session.map(str::to_owned),
                token: None,
            };
            let options = CallOptions {
                client: Some(client),
                ..CallOptions::default()
            };
            let caller = harness.principal(Who::Reseller);
            harness
                .call_with(caller, "probe.session", json!({}), options)
                .await
        };
        assert_eq!(data(through(Some(&id_hash)).await), json!(id_hash));
        let none = through(None).await;
        assert_eq!(none.error().expect("refused").key, ERROR_OWN_SESSION);
        for change in [
            "link_principal_id = principal_id",
            "link_principal_id = NULL, revoked_at = now()",
        ] {
            harness
                .db()
                .execute_unprepared(&format!("UPDATE auth_session SET {change}"))
                .await
                .expect("the session changes");
            let reply = through(Some(&id_hash)).await;
            assert_eq!(
                reply.error().expect(change).key,
                ERROR_OWN_SESSION,
                "{change}"
            );
        }
        harness.finish().await;
    }

    #[tokio::test]
    async fn a_password_replaced_after_its_check_confirms_nothing() {
        let harness = boot().await;
        let held = harness.db().begin().await.expect("a transaction");
        held.execute_unprepared("UPDATE auth_password SET hash = 'replaced'")
            .await
            .expect("the hashes are replaced");
        let params = json!({ "current": PASSWORD });
        let (late, ()) = tokio::join!(harness.call(Who::A1, "probe.confirmed", params), async {
            let waiting = "SELECT pid::text FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'";
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            while harness.database().rows(waiting).await.is_empty() {
                assert!(tokio::time::Instant::now() < deadline, "nothing waited");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            held.commit().await.expect("the change commits");
        });
        assert_eq!(late.error().expect("refused").key, "auth.error.credentials");
        harness.finish().await;
    }

    #[tokio::test]
    async fn an_enrolled_login_also_gives_a_code_and_wrong_codes_lock_it_whatever_the_password() {
        let harness = boot().await;
        let confirm = async |code: Option<&str>| {
            let params = json!({ "current": PASSWORD, "code": code });
            harness.call(Who::A1, "probe.confirmed", params).await
        };
        let field = |reply: &Reply| {
            let error = reply.error().expect("refused");
            let field = error.fields.first().expect("a field");
            (field.path.clone(), field.key.clone())
        };
        let named = |key: &str| ("code".to_owned(), Some(key.to_owned()));
        let stored = harness
            .database()
            .rows("SELECT p.hash FROM auth_password p JOIN keel_principal k ON k.id = p.principal_id WHERE k.login = 'a1'")
            .await;
        assert_eq!(data(confirm(None).await), json!(stored[0]));

        let enrolled = data(harness.call(Who::A1, "auth.totp.enroll", json!({})).await);
        let secret =
            decode_secret(enrolled["secret"].as_str().expect("a secret")).expect("a base32 secret");
        let current = || code(&secret, step_at(harness.clock().now())).expect("a code");
        let params = json!({ "code": current() });
        data(harness.call(Who::A1, "auth.totp.confirm", params).await);
        harness.clock().advance(Duration::seconds(STEP_SECONDS));

        assert_eq!(
            field(&confirm(None).await),
            named("auth.error.code_required")
        );
        assert_eq!(data(confirm(Some(&current())).await), json!(stored[0]));
        for _ in 0..LOCKOUT_THRESHOLD {
            assert_eq!(
                field(&confirm(Some("000000")).await),
                named("auth.error.code")
            );
        }
        let locked = confirm(None).await;
        assert_eq!(locked.error().expect("locked").key, "auth.error.locked");
        harness.finish().await;
    }
}
