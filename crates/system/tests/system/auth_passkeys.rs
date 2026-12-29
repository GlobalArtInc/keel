use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use keel_sdk::chrono::Duration;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_sdk::serde_json;
use keel_sdk::system::SecretCipher;
use keel_system::audit::api::Flush;
use keel_system::auth::{
    ACCOUNT_INACTIVE, ADDRESS_SET, LOCKOUT_THRESHOLD, MODULE as AUTH,
    SETTING_RATE_GUEST_PER_MINUTE, SETTING_SHELL_URL, TOTP_STEP_SECONDS, decode_totp_secret,
    totp_code, totp_step,
};
use keel_system::notify::CHANNEL_SET;
use keel_testkit::{Answer, Harness, TestHttp, Who, tokio};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use sha2::{Digest, Sha256};

use super::notify_mail::wait_until;

const PASSWORD: &str = "correct-horse";
const SHELL: &str = "https://panel.example:8443/keel";
const ORIGIN: &str = "https://panel.example:8443";
const HOST: &str = "panel.example";
const JSON: (&str, &str) = ("content-type", "application/json");
const VERIFIED: u8 = 0x05;
const CREATED: u8 = 0x45;

const CHALLENGE: &str = "auth.passkey.challenge";
const VERIFY: &str = "auth.passkey.verify";
const BEGIN: &str = "auth.passkey.begin";
const ADD: &str = "auth.passkey.add";
const DELETE: &str = "auth.passkey.delete";

const FLOW: &str = "auth.error.flow";
const PASSKEY: &str = "auth.error.passkey";
const OWN_SESSION: &str = "auth.error.own_session";

struct Device {
    pair: EcdsaKeyPair,
    random: SystemRandom,
    id: [u8; 32],
}

impl Device {
    fn new() -> Self {
        let random = SystemRandom::new();
        let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let document = EcdsaKeyPair::generate_pkcs8(algorithm, &random).expect("a key");
        let pair =
            EcdsaKeyPair::from_pkcs8(algorithm, document.as_ref(), &random).expect("a key pair");
        let mut id = [0; 32];
        random.fill(&mut id).expect("entropy");
        Self { pair, random, id }
    }

    fn created(&self, challenge: &Value, flags: u8) -> Value {
        let point = self.pair.public_key().as_ref();
        let data = [
            &header(flags, 0)[..],
            &[0; 16],
            &[0, 32],
            &self.id,
            b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20",
            &point[1..33],
            b"\x22\x58\x20",
            &point[33..],
        ]
        .concat();
        json!({
            "name": "phone",
            "id": encoded(&self.id),
            "clientData": encoded(&client_data("webauthn.create", challenge)),
            "authenticatorData": encoded(&data),
        })
    }

    fn answer(&self, challenge: &Value, owner: &str, count: u32) -> Value {
        let client = client_data("webauthn.get", challenge);
        let data = header(VERIFIED, count);
        let message = [&data[..], Sha256::digest(&client).as_slice()].concat();
        let signature = self.pair.sign(&self.random, &message).expect("a signature");
        json!({
            "id": encoded(&self.id),
            "clientData": encoded(&client),
            "authenticatorData": encoded(&data),
            "signature": encoded(signature.as_ref()),
            "userHandle": encoded(owner.as_bytes()),
        })
    }
}

fn encoded(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn header(flags: u8, count: u32) -> Vec<u8> {
    [
        Sha256::digest(HOST).as_slice(),
        &[flags],
        &count.to_be_bytes(),
    ]
    .concat()
}

fn client_data(kind: &str, challenge: &Value) -> Vec<u8> {
    json!({ "type": kind, "challenge": challenge, "origin": ORIGIN, "crossOrigin": false })
        .to_string()
        .into_bytes()
}

struct Stand {
    harness: Harness,
    http: TestHttp,
}

async fn stand() -> Stand {
    let harness = Harness::new()
        .module(&AUTH)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::audit::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .boot()
        .await;
    let http = harness.http().await;
    let stand = Stand { harness, http };
    for (key, value) in [
        (SETTING_SHELL_URL, json!(SHELL)),
        (SETTING_RATE_GUEST_PER_MINUTE, json!(1000)),
    ] {
        let params = json!({ "key": key, "value": value });
        stand.by(Who::Admin, "settings.set", params).await;
    }
    for who in [Who::Reseller, Who::A1, Who::A2] {
        let params = json!({ "principal": stand.id(who), "password": PASSWORD });
        stand.by(Who::Owner, "auth.password.set", params).await;
    }
    stand.offer(true).await;
    stand
}

impl Stand {
    fn id(&self, who: Who) -> String {
        self.harness.principal(who).id.to_string()
    }

    async fn by(&self, who: Who, func: &str, params: Value) -> Value {
        let reply = self.harness.call(who, func, params).await;
        reply
            .data()
            .unwrap_or_else(|| panic!("{func} by {who}: {:?}", reply.error()))
            .clone()
    }

    async fn execute(&self, sql: &str) {
        self.harness
            .db()
            .execute_unprepared(sql)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.harness.database().rows(sql).await
    }

    async fn offer(&self, enabled: bool) {
        let sql = format!("UPDATE auth_method SET enabled = {enabled} WHERE id = 'passkey'");
        self.execute(&sql).await;
    }

    async fn post(&self, func: &str, credential: Option<(&str, &str)>, params: &Value) -> Answer {
        let mut headers = vec![JSON];
        headers.extend(credential);
        let path = format!("/api/v1/call/{func}");
        self.http
            .request("POST", &path, &headers, Some(&params.to_string()))
            .await
    }

    async fn own(&self, cookie: &str, func: &str, params: Value) -> Answer {
        self.post(func, Some(("cookie", cookie)), &params).await
    }

    async fn login(&self, who: Who) -> String {
        let params = json!({ "login": who.login(), "password": PASSWORD });
        cookie_of(&self.post("auth.login", None, &params).await)
    }

    async fn invited(&self, cookie: &str) -> Value {
        data(
            &self
                .own(cookie, BEGIN, json!({ "current": PASSWORD }))
                .await,
        )["challenge"]
            .clone()
    }

    async fn added(&self, cookie: &str, device: &Device) -> Value {
        let created = device.created(&self.invited(cookie).await, CREATED);
        data(&self.own(cookie, ADD, created).await)["id"].clone()
    }

    async fn asked(&self) -> Value {
        data(&self.post(CHALLENGE, None, &json!({})).await)["challenge"].clone()
    }

    async fn enter(&self, device: &Device, who: Who, count: u32) -> Answer {
        let answer = device.answer(&self.asked().await, &self.id(who), count);
        self.post(VERIFY, None, &answer).await
    }
}

fn data(answer: &Answer) -> Value {
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.json()["data"].clone()
}

fn cookie_of(answer: &Answer) -> String {
    answer
        .session_cookie()
        .unwrap_or_else(|| panic!("no session cookie: {}", answer.body))
}

fn key_of(answer: &Answer) -> String {
    let error = answer.json()["error"].clone();
    let key = error["fields"][0]["key"].as_str().or(error["key"].as_str());
    key.unwrap_or_else(|| panic!("an error was expected: {}", answer.body))
        .to_owned()
}

#[tokio::test]
async fn a_passkey_added_with_the_password_and_the_code_opens_a_session_without_either() {
    let stand = stand().await;
    let enrolled = stand.by(Who::A1, "auth.totp.enroll", json!({})).await;
    let secret = decode_totp_secret(enrolled["secret"].as_str().expect("a secret"))
        .expect("a base32 secret");
    let clock = stand.harness.clock();
    let code = || totp_code(&secret, totp_step(clock.now())).expect("a code");
    let cookie = stand.login(Who::A1).await;
    let confirmation = json!({ "code": code() });
    stand.by(Who::A1, "auth.totp.confirm", confirmation).await;
    clock.advance(Duration::seconds(TOTP_STEP_SECONDS));

    let params = json!({ "current": PASSWORD });
    let without_code = stand.own(&cookie, BEGIN, params).await;
    assert_eq!(key_of(&without_code), "auth.error.code_required");
    let params = json!({ "current": PASSWORD, "code": code() });
    let begun = data(&stand.own(&cookie, BEGIN, params).await);
    let me = stand.id(Who::A1);
    assert_eq!(
        begun,
        json!({
            "challenge": begun["challenge"],
            "rpId": HOST,
            "rpName": HOST,
            "user": { "id": encoded(me.as_bytes()), "name": "a1" },
            "algorithms": [-7, -257],
            "exclude": [],
            "timeout": 300_000
        })
    );
    let device = Device::new();
    let mut created = device.created(&begun["challenge"], CREATED);
    created["name"] = json!(" \u{7}\u{200b} ");
    let nameless = stand.own(&cookie, ADD, created.clone()).await;
    assert_eq!(key_of(&nameless), "keel.schema.minLength");
    created["name"] = json!(" my\u{7}\u{202e}\u{2028}\u{2029} phone ");
    let added = data(&stand.own(&cookie, ADD, created).await);
    assert_eq!(added["name"], json!("my phone"));

    let asked = data(&stand.post(CHALLENGE, None, &json!({})).await);
    assert_eq!(
        asked,
        json!({ "challenge": asked["challenge"], "rpId": HOST, "timeout": 300_000 })
    );
    let answer = device.answer(&asked["challenge"], &me, 7);
    let entered = stand.post(VERIFY, None, &answer).await;
    assert_eq!(data(&entered)["state"], json!("authenticated"));
    assert_eq!(data(&entered)["principal"]["login"], json!("a1"));
    cookie_of(&entered);
    let opened = "SELECT method FROM auth_session ORDER BY method";
    assert_eq!(stand.rows(opened).await, ["passkey", "password"]);
    let stored = "SELECT algorithm || ' ' || sign_count || ' ' || rp_id FROM auth_passkey";
    assert_eq!(stand.rows(stored).await, ["ES256 7 panel.example"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn the_choice_to_be_kept_waits_on_the_server_for_the_answer_of_the_passkey() {
    let stand = stand().await;
    let device = Device::new();
    stand.added(&stand.login(Who::A1).await, &device).await;
    for (count, remember) in [(1, true), (2, false)] {
        let params = json!({ "remember": remember });
        let asked = data(&stand.post(CHALLENGE, None, &params).await);
        let answer = device.answer(&asked["challenge"], &stand.id(Who::A1), count);
        let entered = stand.post(VERIFY, None, &answer).await;
        assert_eq!(data(&entered)["state"], json!("authenticated"));
        let set_cookie = entered.set_cookie().expect("a Set-Cookie header");
        assert_eq!(set_cookie.contains("; Max-Age="), remember, "{set_cookie}");
    }
    let kept = "SELECT remembered::text FROM auth_session WHERE method = 'passkey' \
         ORDER BY remembered";
    assert_eq!(stand.rows(kept).await, ["false", "true"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn passkeys_change_only_in_a_session_the_person_opened_and_wrong_passwords_lock_them() {
    let stand = stand().await;
    let a1 = stand.id(Who::A1);
    let own = stand.login(Who::A1).await;
    let minted = data(
        &stand
            .own(&own, "auth.token.create", json!({ "name": "t" }))
            .await,
    );
    let token = format!("Bearer {}", minted["token"].as_str().expect("a token"));
    let params = json!({ "principal": a1, "ttl": 60, "redirect": "/" });
    let issued = stand.by(Who::Reseller, "auth.key.issue", params).await;
    let params = json!({ "key": issued["key"] });
    let by_key = cookie_of(&stand.post("auth.key.redeem", None, &params).await);
    let under = stand.login(Who::Reseller).await;
    let params = json!({ "principal": a1 });
    data(&stand.own(&under, "auth.su", params).await);
    let created = Device::new().created(&json!("x"), CREATED);
    for (func, params) in [
        (BEGIN, json!({ "current": PASSWORD })),
        (ADD, created),
        (DELETE, json!({ "id": a1 })),
    ] {
        for credential in [
            ("authorization", token.as_str()),
            ("cookie", by_key.as_str()),
            ("cookie", under.as_str()),
        ] {
            let refused = stand.post(func, Some(credential), &params).await;
            assert_eq!(key_of(&refused), OWN_SESSION, "{func} {credential:?}");
        }
    }

    let without = stand.own(&own, BEGIN, json!({})).await;
    assert_eq!(key_of(&without), "auth.error.current_required");
    for _ in 0..LOCKOUT_THRESHOLD {
        let wrong = stand.own(&own, BEGIN, json!({ "current": "not-it" })).await;
        assert_eq!(key_of(&wrong), "auth.error.credentials");
    }
    for (func, params) in [
        (BEGIN, json!({ "current": PASSWORD })),
        (
            ADDRESS_SET,
            json!({ "current": PASSWORD, "value": "a@example.org" }),
        ),
    ] {
        let locked = stand.own(&own, func, params).await;
        assert_eq!(key_of(&locked), "auth.error.locked", "{func}");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_challenge_serves_once_for_its_own_step_session_and_password() {
    let stand = stand().await;
    let me = stand.id(Who::A1);
    let cookie = stand.login(Who::A1).await;
    let device = Device::new();
    let created = device.created(&stand.invited(&cookie).await, CREATED);
    data(&stand.own(&cookie, ADD, created.clone()).await);
    let again = stand.own(&cookie, ADD, created).await;
    assert_eq!((again.status, key_of(&again)), (401, FLOW.to_owned()));

    let answer = device.answer(&stand.asked().await, &me, 1);
    data(&stand.post(VERIFY, None, &answer).await);
    let again = stand.post(VERIFY, None, &answer).await;
    assert_eq!((again.status, key_of(&again)), (401, FLOW.to_owned()));

    let another = Device::new();
    let for_entry = stand.asked().await;
    let for_adding = stand.invited(&cookie).await;
    for _ in 0..2 {
        let created = another.created(&for_entry, CREATED);
        let misused = stand.own(&cookie, ADD, created).await;
        assert_eq!(key_of(&misused), FLOW);
        let answer = device.answer(&for_adding, &me, 2);
        let misused = stand.post(VERIFY, None, &answer).await;
        assert_eq!(key_of(&misused), FLOW);
    }
    let answer = device.answer(&for_entry, &me, 2);
    let burnt = stand.post(VERIFY, None, &answer).await;
    assert_eq!(key_of(&burnt), FLOW);

    let elsewhere = stand.login(Who::A1).await;
    let stranger = stand.login(Who::A2).await;
    for foreign in [&elsewhere, &stranger] {
        let created = another.created(&stand.invited(&cookie).await, CREATED);
        let refused = stand.own(foreign, ADD, created).await;
        assert_eq!(key_of(&refused), FLOW);
    }

    let created = another.created(&stand.invited(&cookie).await, CREATED);
    let params = json!({ "current": PASSWORD, "password": "battery-staple" });
    data(&stand.own(&cookie, "auth.password.set", params).await);
    let refused = stand.own(&cookie, ADD, created).await;
    assert_eq!(key_of(&refused), FLOW);

    let late = device.answer(&stand.asked().await, &me, 2);
    stand.harness.clock().advance(Duration::minutes(5));
    let expired = stand.post(VERIFY, None, &late).await;
    assert_eq!(key_of(&expired), FLOW);
    let count = "SELECT count(*)::text FROM auth_passkey";
    assert_eq!(stand.rows(count).await, ["1"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn every_answer_that_does_not_fit_the_stored_passkey_is_one_refusal() {
    let stand = stand().await;
    let (me, other) = (stand.id(Who::A1), stand.id(Who::A2));
    let cookie = stand.login(Who::A1).await;
    let device = Device::new();
    stand.added(&cookie, &device).await;
    data(&stand.enter(&device, Who::A1, 5).await);

    let refusal = async |answer: Value| {
        let refused = stand.post(VERIFY, None, &answer).await;
        assert_eq!(refused.set_cookie(), None);
        let mut error = refused.json()["error"].clone();
        error["requestId"] = Value::Null;
        (refused.status, error)
    };
    let stranger = Device::new();
    let unknown = refusal(stranger.answer(&stand.asked().await, &me, 6)).await;
    assert_eq!((unknown.0, &unknown.1["key"]), (403, &json!(PASSKEY)));
    let mut forged = stranger.answer(&stand.asked().await, &me, 6);
    forged["id"] = json!(encoded(&device.id));
    let mut padded = device.answer(&stand.asked().await, &me, 6);
    padded["signature"] = json!("?");
    for (what, answer) in [
        ("another signature", forged),
        ("no base64url", padded),
        (
            "another person",
            device.answer(&stand.asked().await, &other, 6),
        ),
        ("nobody", device.answer(&stand.asked().await, "", 6)),
        ("a copy", device.answer(&stand.asked().await, &me, 5)),
    ] {
        assert_eq!(refusal(answer).await, unknown, "{what}");
    }
    let stored = "SELECT sign_count::text FROM auth_passkey";
    assert_eq!(stand.rows(stored).await, ["5"]);

    stand
        .execute("UPDATE auth_passkey SET rp_id = 'old.example'")
        .await;
    let answer = device.answer(&stand.asked().await, &me, 6);
    assert_eq!(refusal(answer).await, unknown, "another address");
    stand.harness.finish().await;
}

#[tokio::test]
async fn one_of_two_simultaneous_answers_with_the_same_count_opens_a_session() {
    let stand = stand().await;
    let device = Device::new();
    stand.added(&stand.login(Who::A1).await, &device).await;
    let held = stand.harness.db().begin().await.expect("a transaction");
    held.execute_unprepared("SELECT 1 FROM auth_passkey FOR UPDATE")
        .await
        .expect("the passkey is held");
    let (first, second, ()) = tokio::join!(
        stand.enter(&device, Who::A1, 3),
        stand.enter(&device, Who::A1, 3),
        async {
            let waiting = "SELECT pid::text FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'";
            wait_until("both answers wait for the passkey", || async {
                stand.rows(waiting).await.len() == 2
            })
            .await;
            held.commit().await.expect("the passkey is let go");
        }
    );
    let (entered, refused) = match first.status {
        200 => (first, second),
        _ => (second, first),
    };
    cookie_of(&entered);
    assert_eq!(
        (refused.status, key_of(&refused)),
        (403, PASSKEY.to_owned())
    );
    let opened = "SELECT method FROM auth_session WHERE method = 'passkey'";
    assert_eq!(stand.rows(opened).await, ["passkey"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_passkey_passes_no_lock_no_suspension_and_no_method_switched_off() {
    let stand = stand().await;
    let me = stand.id(Who::A1);
    let cookie = stand.login(Who::A1).await;
    let device = Device::new();
    stand.added(&cookie, &device).await;

    let answer = device.answer(&stand.asked().await, &me, 1);
    let created = Device::new().created(&stand.invited(&cookie).await, CREATED);
    stand.offer(false).await;
    let refused = stand.post(VERIFY, None, &answer).await;
    assert_eq!(key_of(&refused), FLOW);
    let refused = stand.own(&cookie, ADD, created).await;
    assert_eq!(key_of(&refused), FLOW);
    let off = stand.post(CHALLENGE, None, &json!({})).await;
    assert_eq!(key_of(&off), "auth.error.method_unknown");
    let off = stand
        .own(&cookie, BEGIN, json!({ "current": PASSWORD }))
        .await;
    assert_eq!(key_of(&off), "auth.error.method_unknown");
    stand.offer(true).await;

    let wrong = json!({ "login": "a1", "password": "not-it" });
    for _ in 0..LOCKOUT_THRESHOLD {
        stand.post("auth.login", None, &wrong).await;
    }
    let locked = stand.enter(&device, Who::A1, 1).await;
    assert_eq!(key_of(&locked), "auth.error.locked");
    let params = json!({ "login": "a1" });
    stand.by(Who::Admin, "auth.unlock", params).await;

    let account = stand.harness.principal(Who::A1).account_id;
    let params = json!({ "id": account });
    stand.by(Who::Admin, "keel.account.suspend", params).await;
    let suspended = stand.enter(&device, Who::A1, 1).await;
    assert_eq!(key_of(&suspended), ACCOUNT_INACTIVE);
    let params = json!({ "id": account });
    stand.by(Who::Admin, "keel.account.resume", params).await;
    data(&stand.enter(&device, Who::A1, 1).await);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_deleted_passkey_ends_what_passkeys_opened_except_the_session_that_deletes_it() {
    let stand = stand().await;
    let by_password = stand.login(Who::A1).await;
    let (device, spare) = (Device::new(), Device::new());
    let id = stand.added(&by_password, &device).await;
    stand.added(&by_password, &spare).await;
    let theirs = stand
        .added(&stand.login(Who::A2).await, &Device::new())
        .await;
    let deleting = cookie_of(&stand.enter(&device, Who::A1, 1).await);
    let other = cookie_of(&stand.enter(&spare, Who::A1, 1).await);
    let minted = data(
        &stand
            .own(&other, "auth.token.create", json!({ "name": "t" }))
            .await,
    );
    let token = format!("Bearer {}", minted["token"].as_str().expect("a token"));

    let foreign = stand.own(&deleting, DELETE, json!({ "id": theirs })).await;
    assert_eq!(key_of(&foreign), "keel.error.not_found");
    let deleted = stand.own(&deleting, DELETE, json!({ "id": id })).await;
    assert_eq!(data(&deleted), json!({ "deleted": true }));
    for (credential, status) in [
        (("cookie", deleting.as_str()), 200),
        (("cookie", by_password.as_str()), 200),
        (("cookie", other.as_str()), 401),
        (("authorization", token.as_str()), 401),
    ] {
        let boot = stand
            .http
            .request("GET", "/api/v1/boot", &[credential], None)
            .await;
        assert_eq!(boot.status, status, "{credential:?}: {}", boot.body);
    }
    let gone = stand.enter(&device, Who::A1, 2).await;
    assert_eq!(key_of(&gone), PASSKEY);

    stand.execute("DELETE FROM auth_password").await;
    let left = "SELECT id FROM auth_passkey WHERE rp_id = 'panel.example' ORDER BY created_at, id";
    let kept = stand.rows(left).await;
    assert_eq!(kept.len(), 2);
    let entered = cookie_of(&stand.enter(&spare, Who::A1, 2).await);
    for (func, params) in [
        (DELETE, json!({ "id": kept[0] })),
        (BEGIN, json!({ "current": PASSWORD })),
    ] {
        let refused = stand.own(&entered, func, params).await;
        assert_eq!(key_of(&refused), "auth.error.password_absent", "{func}");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_login_holds_twenty_passkeys_and_a_passkey_belongs_to_one_login() {
    let stand = stand().await;
    let cookie = stand.login(Who::A1).await;
    let device = Device::new();
    stand.added(&cookie, &device).await;
    let stranger = stand.login(Who::A2).await;
    let created = device.created(&stand.invited(&stranger).await, CREATED);
    let taken = stand.own(&stranger, ADD, created).await;
    assert_eq!(key_of(&taken), "auth.error.passkey_exists");
    let unverified = Device::new().created(&stand.invited(&stranger).await, CREATED & !0x04);
    let unsupported = stand.own(&stranger, ADD, unverified).await;
    assert_eq!(key_of(&unsupported), "auth.error.passkey_unsupported");

    let me = stand.id(Who::A1);
    stand
        .execute(&format!(
            "INSERT INTO auth_passkey (id, principal_id, credential_id, algorithm, public_key, \
             sign_count, backup_eligible, rp_id, name, created_at) SELECT 'key-' || n, '{me}', \
             'key-' || n, 'ES256', 'k', 0, false, 'old.example', 'k', now() \
             FROM generate_series(1, 18) n"
        ))
        .await;
    let params = json!({ "current": PASSWORD });
    let begun = data(&stand.own(&cookie, BEGIN, params.clone()).await);
    assert_eq!(begun["exclude"], json!([encoded(&device.id)]));
    let first = Device::new().created(&begun["challenge"], CREATED);
    let second = Device::new().created(&stand.invited(&cookie).await, CREATED);
    let (first, second) = tokio::join!(
        stand.own(&cookie, ADD, first),
        stand.own(&cookie, ADD, second)
    );
    let refused = if first.status == 200 { second } else { first };
    assert_eq!(key_of(&refused), "auth.error.passkey_limit");
    let full = stand.own(&cookie, BEGIN, params).await;
    assert_eq!(key_of(&full), "auth.error.passkey_limit");
    assert_eq!(full.json()["error"]["params"], json!({ "max": 20 }));
    let count = format!("SELECT count(*)::text FROM auth_passkey WHERE principal_id = '{me}'");
    assert_eq!(stand.rows(&count).await, ["20"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn the_owner_is_told_of_a_new_passkey_and_the_trail_names_the_login_without_the_answer() {
    let stand = stand().await;
    let a1 = stand.id(Who::A1);
    for (func, params) in [
        (
            CHANNEL_SET,
            json!({
                "kind": "email",
                "name": "nowhere",
                "enabled": true,
                "email": {
                    "host": "127.0.0.1",
                    "port": 9,
                    "security": "none",
                    "from": "keel@example.org",
                    "to": "ops@example.org"
                }
            }),
        ),
        (
            ADDRESS_SET,
            json!({ "principal": a1, "value": "a1@example.org" }),
        ),
    ] {
        stand.by(Who::Admin, func, params).await;
    }
    let cookie = stand.login(Who::A1).await;
    let device = Device::new();
    let (invited, asked) = (stand.invited(&cookie).await, stand.asked().await);
    let created = device.created(&invited, CREATED);
    data(&stand.own(&cookie, ADD, created.clone()).await);
    let answer = device.answer(&asked, &a1, 1);
    data(&stand.post(VERIFY, None, &answer).await);

    let letters = "SELECT template || ' ' || address FROM notify_direct";
    wait_until("the letter is queued", || async {
        stand.rows(letters).await == ["auth.identity.linked a1@example.org"]
    })
    .await;
    let sealed = stand.rows("SELECT params_sealed FROM notify_direct").await;
    let services = stand.harness.registry().services();
    let cipher = services.get::<dyn SecretCipher>().expect("a cipher");
    let opened = cipher.open(&sealed[0]).expect("the letter opens");
    let params: Value = serde_json::from_slice(&opened).expect("json");
    let at = stand.harness.clock().now().format("%Y-%m-%d %H:%M UTC");
    assert_eq!(
        params,
        json!({
            "what": "Passkey (phone)",
            "at": at.to_string(),
            "ip": "127.0.0.1",
            "link": format!("{SHELL}/f/auth.totp.enroll")
        })
    );

    let flush = services.get::<Flush>().expect("the audit module");
    flush.flush().await.expect("the worker answers the flush");
    let trail = stand
        .rows(
            "SELECT principal_login || ' ' || params_redacted::text FROM audit_call \
             WHERE function = 'auth.passkey.verify'",
        )
        .await;
    assert_eq!(trail.len(), 1, "{trail:?}");
    let (login, params) = trail[0].split_once(' ').expect("a login");
    assert_eq!(login, "a1");
    let params: Value = serde_json::from_str(params).expect("json");
    assert_eq!(
        params,
        json!({
            "id": "***",
            "clientData": "***",
            "authenticatorData": "***",
            "signature": "***",
            "userHandle": "***"
        })
    );
    let hidden = [
        &created["clientData"],
        &answer["clientData"],
        &invited,
        &asked,
    ];
    for needle in hidden.map(|value| value.as_str().expect("a text")) {
        let leaked = stand
            .rows(&format!(
                "SELECT count(*)::text FROM audit_call \
                 WHERE params_redacted::text || coalesce(after::text, '') LIKE '%{needle}%'"
            ))
            .await;
        assert_eq!(leaked, ["0"]);
    }
    stand.harness.finish().await;
}
