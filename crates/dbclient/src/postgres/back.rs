use std::time::Duration;

use keel_sdk::Result;

use super::{
    APPLICATION, END_WAIT_MS, MARKED, MEMBERSHIP_OPTIONS, Session, blocked, checked_database,
    describe, drop_owner, entrance, fail, grant_membership, owned, owner_of, password_statement,
    role, self_grant, together,
};
use crate::api::{Password, Provider, Server, Shape, Tls, Withdrawn};
use crate::dump::{Extension, Finished, Lacking, Opened};
use crate::error::{self, AUTH, BUSY, EXISTS, INTERNAL, RESTORE_LOGIN, RESTORE_VERSION};
use crate::name::{self, postgres_identifier as ident, postgres_literal as literal};
use crate::rows::capped;
use crate::scram;

const ID: usize = 26;
const LOCALE_PROVIDERS: u32 = 150_000;
const ICU_RULES: u32 = 160_000;
const BUILTIN_PROVIDER: u32 = 170_000;
const OWN_SCHEMAS: [&str; 2] = ["public", "pg_catalog"];
const SHAPE: &str = "SELECT pg_encoding_to_char(d.encoding)::text, d.datcollate::text, \
    d.datctype::text, to_jsonb(d)->>'datlocprovider', \
    COALESCE(to_jsonb(d)->>'datlocale', to_jsonb(d)->>'daticulocale'), \
    to_jsonb(d)->>'daticurules' FROM pg_database d WHERE d.datname = $1";
const UNTRUSTED: &str = "SELECT n FROM unnest($1::text[]) n \
    WHERE NOT EXISTS (SELECT 1 FROM pg_available_extensions a \
    JOIN pg_available_extension_versions v ON v.name = a.name AND v.version = a.default_version \
    WHERE a.name = n AND (v.trusted OR NOT v.superuser))";
const INSTALLED: &str = "SELECT extname::text FROM pg_extension";
const PRESENT: &str = "SELECT nspname::text FROM pg_namespace";
const VALID_UNTIL: &str = "SELECT to_char((clock_timestamp() + make_interval(secs => $1)) \
    AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') || '+00'";
const OWN_ADDRESS: &str = "SELECT host(inet_client_addr())";
const END_SESSIONS: &str =
    "SELECT pg_terminate_backend(a.pid, $2) FROM pg_stat_activity a WHERE a.usename = $1";
const SESSIONS_LEFT: &str = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.usename = $1)";
const IS_TEMPLATE: &str = "SELECT datistemplate FROM pg_database WHERE datname = $1";
const MEMBERS: &str = "SELECT m.rolname::text FROM pg_auth_members a \
    JOIN pg_roles r ON r.oid = a.roleid JOIN pg_roles m ON m.oid = a.member \
    WHERE r.rolname = $1 AND m.rolname <> session_user";
const GRANTEES: &str = "SELECT DISTINCT g.rolname::text FROM pg_database d, \
    LATERAL aclexplode(d.datacl) a JOIN pg_roles g ON g.oid = a.grantee \
    WHERE d.datname = $1 AND a.grantee <> d.datdba";

#[derive(Clone)]
pub(crate) struct Claim {
    pub(crate) database: String,
    pub(crate) owner: String,
    pub(crate) login: String,
    mark: String,
    restored: String,
    finished: String,
}

#[derive(Clone, Copy)]
enum Stage {
    Begun,
    Restored,
}

struct Mark {
    stage: Option<Stage>,
    is_finished: bool,
    is_plain: bool,
}

impl Claim {
    pub(crate) fn new(server: &Server, id: &str, database: &str) -> Result<Self> {
        let is_id = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        if id.is_empty() || id.len() > ID || !id.bytes().all(is_id) {
            return Err(error::failure(
                INTERNAL,
                format!("the id of a return is 1 to {ID} characters of a-z and 0-9"),
            ));
        }
        let database = checked_database(server, name::postgres_new_database(database)?)?;
        let mark = format!("{APPLICATION} returns the copy {id} into the database {database}");
        let claim = Self {
            database: database.to_owned(),
            owner: name::owner_of(database),
            login: format!("keel_restore_{id}"),
            restored: format!("{mark}; restored"),
            finished: format!("{mark}; finished"),
            mark,
        };
        for role in [&claim.owner, &claim.login] {
            if name::postgres_reserved_role(role, &server.login) {
                return Err(name::reserved(format!("the role {role}")));
            }
        }
        Ok(claim)
    }
}

pub(super) async fn shape_of(session: &mut Session<'_>, database: &str) -> Result<Option<Shape>> {
    type Row = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let server = session.server;
    let row: Option<Row> = sqlx::query_as(SHAPE)
        .bind(database)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let Some((encoding, collate, ctype, provider, locale, rules)) = row else {
        return Ok(None);
    };
    let provider = match provider.as_deref() {
        None | Some("c") => Provider::Libc,
        Some("i") => Provider::Icu,
        Some("b") => Provider::Builtin,
        Some(other) => {
            tracing::warn!(
                provider = %error::clip(other),
                "a database has a locale provider the panel does not know, and its shape is not kept"
            );
            return Ok(None);
        }
    };
    Ok(Some(Shape {
        encoding,
        provider,
        collate,
        ctype,
        locale,
        rules,
        size_bytes: None,
    }))
}

fn kind(shape: Option<&Shape>, version: u32) -> Result<String> {
    let Some(shape) = shape else {
        return Ok("ENCODING 'UTF8'".to_owned());
    };
    let (provider, option, since) = match (shape.provider, &shape.rules) {
        (Provider::Libc, _) => ("libc", None, 0),
        (Provider::Icu, None) => ("icu", Some("ICU_LOCALE"), LOCALE_PROVIDERS),
        (Provider::Icu, Some(_)) => ("icu", Some("ICU_LOCALE"), ICU_RULES),
        (Provider::Builtin, _) => ("builtin", Some("BUILTIN_LOCALE"), BUILTIN_PROVIDER),
    };
    if version < since {
        return Err(error::failure(
            RESTORE_VERSION,
            format!(
                "the locale of the copy needs PostgreSQL {}, and the server runs {}",
                since / 10_000,
                version / 10_000
            ),
        ));
    }
    let mut kind = format!(
        "ENCODING {} LC_COLLATE {} LC_CTYPE {}",
        literal(&shape.encoding),
        literal(&shape.collate),
        literal(&shape.ctype)
    );
    if version >= LOCALE_PROVIDERS {
        kind.push_str(&format!(" LOCALE_PROVIDER {provider}"));
    }
    if let (Some(option), Some(locale)) = (option, &shape.locale) {
        kind.push_str(&format!(" {option} {}", literal(locale)));
    }
    if let (Provider::Icu, Some(rules)) = (shape.provider, &shape.rules) {
        kind.push_str(&format!(" ICU_RULES {}", literal(rules)));
    }
    Ok(kind)
}

async fn marked(session: &mut Session<'_>, role: &str, claim: &Claim) -> Result<Option<Mark>> {
    let server = session.server;
    let found: Option<(Option<String>, bool, bool, bool)> = sqlx::query_as(MARKED)
        .bind(role)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))?;
    Ok(found.map(|(comment, logs_in, privileged, _)| {
        let comment = comment.unwrap_or_default();
        Mark {
            stage: if comment == claim.mark {
                Some(Stage::Begun)
            } else if comment == claim.restored {
                Some(Stage::Restored)
            } else {
                None
            },
            is_finished: comment == claim.finished,
            is_plain: !logs_in && !privileged,
        }
    }))
}

async fn is_ours(session: &mut Session<'_>, role: &str, claim: &Claim) -> Result<bool> {
    let mark = marked(session, role, claim).await?;
    Ok(mark.is_some_and(|mark| mark.stage.is_some()))
}

async fn owns_nothing_else(session: &mut Session<'_>, claim: &Claim) -> Result<()> {
    let mut others = owned(session, &claim.owner).await?;
    others.retain(|item| item.database.as_deref() != Some(claim.database.as_str()));
    if others.is_empty() {
        return Ok(());
    }
    Err(error::failure(
        EXISTS,
        format!("the role {} owns {}", claim.owner, describe(&others)),
    ))
}

pub(crate) async fn open(
    server: &Server,
    claim: &Claim,
    shape: Option<Shape>,
    source: &str,
) -> Result<Opened> {
    let taken = |what: &str, name: &str| error::failure(EXISTS, format!("the {what} {name}"));
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    session.long().await?;
    let holder = owner_of(&mut session, &claim.database).await?;
    let holder = holder.map(|(holder, _)| holder);
    let is_held_by_others = holder.as_ref().is_some_and(|holder| *holder != claim.owner);
    let stage = match marked(&mut session, &claim.owner, claim).await? {
        None if holder.is_none() => None,
        Some(Mark {
            stage: Some(stage),
            is_plain: true,
            ..
        }) if !is_held_by_others => Some(stage),
        _ if holder.is_some() => return Err(taken("database", &claim.database)),
        _ => return Err(taken("role", &claim.owner)),
    };
    let login = marked(&mut session, &claim.login, claim).await?;
    if login.as_ref().is_some_and(|login| login.stage.is_none()) {
        return Err(taken("role", &claim.login));
    }
    if stage.is_some() {
        owns_nothing_else(&mut session, claim).await?;
    }
    if holder.is_some() && matches!(stage, Some(Stage::Restored)) {
        session.close().await;
        return Ok(Opened::Restored);
    }
    let shape = match shape {
        Some(shape) => Some(shape),
        None => shape_of(&mut session, source).await?,
    };
    let kind = kind(shape.as_ref(), session.version)?;
    let mut is_made = holder.is_some();
    if login.is_some() {
        disarm(&mut session, claim).await?;
        if is_made {
            drop_made(&mut session, claim).await?;
            is_made = false;
        }
        dismiss(&mut session, claim).await?;
    }
    let (database, role) = (ident(&claim.database), ident(&claim.owner));
    let begins = format!("COMMENT ON ROLE {role} IS {}", literal(&claim.mark));
    match stage {
        Some(Stage::Begun) => {}
        Some(Stage::Restored) => session.run(&begins).await?,
        None => {
            let statements = [
                format!("CREATE ROLE {role} NOLOGIN"),
                begins,
                self_grant(&claim.owner, session.version),
            ];
            together(&mut session, &statements).await?;
        }
    }
    if !is_made {
        session
            .run(&format!(
                "CREATE DATABASE {database} OWNER {role} TEMPLATE template0 ALLOW_CONNECTIONS false {kind}"
            ))
            .await?;
    }
    together(&mut session, &entrance(&claim.database, &claim.owner)).await?;
    session.close().await;
    Ok(Opened::Empty)
}

pub(crate) async fn lacking(
    server: &Server,
    claim: &Claim,
    extensions: &[Extension],
) -> Result<Lacking> {
    let mut session = Session::open(server, &claim.database).await?;
    let names: Vec<String> = extensions
        .iter()
        .map(|wanted| wanted.name.clone())
        .collect();
    let untrusted: Vec<String> = capped(
        sqlx::query_scalar(UNTRUSTED)
            .bind(names)
            .fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    let installed: Vec<String> = capped(
        sqlx::query_scalar(INSTALLED).fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    let missing: Vec<Extension> = extensions
        .iter()
        .filter(|wanted| untrusted.contains(&wanted.name) && !installed.contains(&wanted.name))
        .cloned()
        .collect();
    let mut statements = vec![format!("SET LOCAL ROLE {}", ident(&claim.owner))];
    statements.extend(
        missing
            .iter()
            .filter(|wanted| !OWN_SCHEMAS.contains(&wanted.schema.as_str()))
            .map(|wanted| format!("CREATE SCHEMA IF NOT EXISTS {}", ident(&wanted.schema))),
    );
    if statements.len() > 1 {
        together(&mut session, &statements).await?;
    }
    let schemas: Vec<String> = capped(
        sqlx::query_scalar(PRESENT).fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    session.close().await;
    Ok(Lacking {
        extensions: missing,
        schemas,
    })
}

pub(crate) async fn admit(
    server: &Server,
    claim: &Claim,
    password: &Password,
    lifetime: Duration,
) -> Result<()> {
    let verifier = scram::verifier(password)?;
    let mut session = Session::open(server, &server.maintenance_db).await?;
    let until: String = sqlx::query_scalar(VALID_UNTIL)
        .bind(lifetime.as_secs_f64())
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let (owner, login) = (ident(&claim.owner), ident(&claim.login));
    let (gives, inherits) = if session.version >= MEMBERSHIP_OPTIONS {
        (
            " WITH INHERIT FALSE, SET TRUE",
            " WITH INHERIT TRUE, SET FALSE",
        )
    } else {
        ("", "")
    };
    session.run("BEGIN").await?;
    let create = password_statement(
        &format!(
            "CREATE ROLE {login} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS VALID UNTIL {} PASSWORD ",
            literal(&until)
        ),
        &verifier,
    );
    session.run_secret(&create).await?;
    for statement in [
        format!("COMMENT ON ROLE {login} IS {}", literal(&claim.mark)),
        format!("GRANT {owner} TO {login}{gives}"),
        format!("GRANT {login} TO SESSION_USER{inherits}"),
        format!("SET LOCAL ROLE {owner}"),
        format!(
            "GRANT CONNECT ON DATABASE {} TO {login}",
            ident(&claim.database)
        ),
        "COMMIT".to_owned(),
    ] {
        session.run(&statement).await?;
    }
    if let Err(refused) = enter(&mut session, claim, password).await {
        if let Err(failure) = discard(&mut session, claim).await {
            tracing::warn!(login = %claim.login, error = %failure, "a temporary login that could not sign in stays on the server");
        }
        return Err(refused);
    }
    end_sessions(&mut session, claim).await?;
    session
        .run(&format!("ALTER ROLE {login} CONNECTION LIMIT 1"))
        .await?;
    session.close().await;
    Ok(())
}

async fn enter(session: &mut Session<'_>, claim: &Claim, password: &Password) -> Result<()> {
    let server = session.server;
    let guest = Server {
        login: claim.login.clone(),
        password: password.clone(),
        ..server.clone()
    };
    let refused = match Session::open(&guest, &claim.database).await {
        Ok(entered) => {
            entered.close().await;
            return Ok(());
        }
        Err(refused) if refused.key() == AUTH => refused,
        Err(failure) => return Err(failure),
    };
    let address: String = sqlx::query_scalar(OWN_ADDRESS)
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))?;
    Err(error::failure(RESTORE_LOGIN, error::detail(&refused))
        .param("line", admission(&server.tls, &address)))
}

fn admission(tls: &Tls, address: &str) -> String {
    let kind = match tls {
        Tls::Verify { .. } => "hostssl",
        Tls::Off => "host",
    };
    let whole = if address.contains(':') { 128 } else { 32 };
    format!("{kind} all all {address}/{whole} scram-sha-256")
}

pub(crate) async fn confirm(server: &Server, claim: &Claim) -> Result<()> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    disarm(&mut session, claim).await?;
    session
        .run(&format!(
            "COMMENT ON ROLE {} IS {}",
            ident(&claim.owner),
            literal(&claim.restored)
        ))
        .await?;
    session.close().await;
    Ok(())
}

pub(crate) async fn finish(
    server: &Server,
    claim: &Claim,
    owner: Option<&str>,
) -> Result<Finished> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.long().await?;
    let handover = handover(&mut session, claim, owner).await?;
    let has_login = is_ours(&mut session, &claim.login, claim).await?;
    if has_login {
        disarm(&mut session, claim).await?;
    }
    let (database, owner, login) = (
        ident(&claim.database),
        ident(&claim.owner),
        ident(&claim.login),
    );
    session.run("BEGIN").await?;
    if has_login {
        let members = names(&mut session, MEMBERS, &claim.login).await?;
        for member in members {
            let revoke = format!("REVOKE {login} FROM {} CASCADE", ident(&member));
            session.run(&revoke).await?;
        }
    }
    session.run(&format!("SET LOCAL ROLE {owner}")).await?;
    let grantees = names(&mut session, GRANTEES, &claim.database).await?;
    for grantee in grantees {
        let revoke = format!(
            "REVOKE ALL ON DATABASE {database} FROM {} CASCADE",
            ident(&grantee)
        );
        session.run(&revoke).await?;
    }
    for statement in [
        format!("REVOKE ALL ON DATABASE {database} FROM PUBLIC CASCADE"),
        format!("GRANT CONNECT ON DATABASE {database} TO SESSION_USER"),
        format!("ALTER DATABASE {database} RESET ALL"),
        format!("ALTER DATABASE {database} IS_TEMPLATE false CONNECTION LIMIT -1"),
        "SET LOCAL ROLE NONE".to_owned(),
    ] {
        session.run(&statement).await?;
    }
    if has_login {
        session.run(&format!("REVOKE {owner} FROM {login}")).await?;
    }
    session
        .run(&format!(
            "COMMENT ON ROLE {owner} IS {}",
            literal(&claim.finished)
        ))
        .await?;
    session.run("COMMIT").await?;
    let mut login_left = None;
    if has_login && let Err(failure) = dismiss(&mut session, claim).await {
        tracing::warn!(login = %claim.login, error = %failure, "the temporary login of a return stays on the server without a password and without rights of the database");
        login_left = Some(claim.login.clone());
    }
    session.close().await;
    Ok(Finished {
        login_left,
        handover,
    })
}

async fn names(session: &mut Session<'_>, sql: &'static str, of: &str) -> Result<Vec<String>> {
    let server = session.server;
    capped(
        sqlx::query_scalar(sql).bind(of).fetch(&mut session.conn),
        fail(server),
    )
    .await
}

async fn handover(
    session: &mut Session<'_>,
    claim: &Claim,
    owner: Option<&str>,
) -> Result<Vec<String>> {
    let Some(owner) = owner.filter(|owner| {
        !owner.chars().any(char::is_control)
            && !name::postgres_reserved_role(owner, &session.server.login)
    }) else {
        return Ok(Vec::new());
    };
    let Some((false, true, _)) = role(session, owner).await? else {
        return Ok(Vec::new());
    };
    Ok(vec![
        format!(
            "GRANT CONNECT, TEMPORARY ON DATABASE {} TO {};",
            ident(&claim.database),
            ident(owner)
        ),
        format!(
            "{};",
            grant_membership(&claim.owner, owner, session.version)
        ),
        format!(
            "ALTER ROLE {} IN DATABASE {} SET role = {};",
            ident(owner),
            ident(&claim.database),
            literal(&claim.owner)
        ),
    ])
}

async fn disarm(session: &mut Session<'_>, claim: &Claim) -> Result<()> {
    session
        .run(&format!(
            "ALTER ROLE {} NOLOGIN PASSWORD NULL",
            ident(&claim.login)
        ))
        .await?;
    end_sessions(session, claim).await
}

async fn end_sessions(session: &mut Session<'_>, claim: &Claim) -> Result<()> {
    let server = session.server;
    sqlx::query_scalar::<_, bool>(END_SESSIONS)
        .bind(&claim.login)
        .bind(END_WAIT_MS)
        .fetch_all(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let is_left: bool = sqlx::query_scalar(SESSIONS_LEFT)
        .bind(&claim.login)
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))?;
    if is_left {
        return Err(error::failure(
            BUSY,
            format!("a session of {} still runs on the server", claim.login),
        ));
    }
    Ok(())
}

async fn dismiss(session: &mut Session<'_>, claim: &Claim) -> Result<()> {
    if let Err(failure) = end_sessions(session, claim).await {
        tracing::warn!(login = %claim.login, error = %failure, "a session of the temporary login of a return was not ended");
    }
    session
        .run(&format!("DROP ROLE {}", ident(&claim.login)))
        .await
}

async fn discard(session: &mut Session<'_>, claim: &Claim) -> Result<()> {
    disarm(session, claim).await?;
    let statements = [
        format!("SET LOCAL ROLE {}", ident(&claim.owner)),
        format!(
            "REVOKE ALL ON DATABASE {} FROM {}",
            ident(&claim.database),
            ident(&claim.login)
        ),
    ];
    together(session, &statements).await?;
    dismiss(session, claim).await
}

pub(crate) async fn withdraw(server: &Server, claim: &Claim) -> Result<Withdrawn> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    session.long().await?;
    let has_login = is_ours(&mut session, &claim.login, claim).await?;
    let has_owner = is_ours(&mut session, &claim.owner, claim).await?;
    let (database, login) = (&claim.database, &claim.login);
    let mut left = Vec::new();
    if has_login && let Err(failure) = disarm(&mut session, claim).await {
        tracing::warn!(login = %login, error = %failure, "the temporary login of a return was not disarmed");
    }
    let dropped = if has_owner {
        drop_made(&mut session, claim).await
    } else {
        Ok(())
    };
    if has_login {
        if dropped.is_err() {
            left.push(format!(
                "{login} stays until the database {database} is dropped"
            ));
        } else if let Err(failure) = dismiss(&mut session, claim).await {
            left.push(format!(
                "{login} could not be dropped: {}",
                error::detail(&failure)
            ));
        }
    }
    if let Err(failure) = dropped {
        left.push(format!(
            "the database {database} could not be dropped: {}",
            error::detail(&failure)
        ));
    }
    if has_owner {
        let (_, reason) = drop_owner(&mut session, &claim.owner).await?;
        left.extend(reason);
    }
    let is_whole = is_whole(&mut session, claim).await?;
    let is_login_gone = role(&mut session, login).await?.is_none();
    if is_whole && !is_login_gone {
        left.push(format!(
            "the database {database} is whole and belongs to {}",
            claim.owner
        ));
    }
    session.close().await;
    Ok(Withdrawn {
        left,
        is_finished: is_whole && is_login_gone,
        is_whole,
    })
}

async fn is_whole(session: &mut Session<'_>, claim: &Claim) -> Result<bool> {
    let holder = owner_of(session, &claim.database).await?;
    if holder.is_none_or(|(holder, _)| holder != claim.owner) {
        return Ok(false);
    }
    let owner = marked(session, &claim.owner, claim).await?;
    Ok(owner.is_some_and(|owner| owner.is_finished))
}

async fn drop_made(session: &mut Session<'_>, claim: &Claim) -> Result<()> {
    let server = session.server;
    let holder = owner_of(session, &claim.database).await?;
    if holder.is_none_or(|(holder, _)| holder != claim.owner) {
        return Ok(());
    }
    let is_template: Option<bool> = sqlx::query_scalar(IS_TEMPLATE)
        .bind(&claim.database)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let database = ident(&claim.database);
    if is_template == Some(true) {
        session
            .undo(&format!("ALTER DATABASE {database} IS_TEMPLATE false"))
            .await;
    }
    let drop = format!("DROP DATABASE {database} WITH (FORCE)");
    match session.run(&drop).await {
        Ok(()) => Ok(()),
        Err(failure) => Err(blocked(session, &claim.database, failure).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(provider: Provider, locale: Option<&str>, rules: Option<&str>) -> Shape {
        Shape {
            encoding: "UTF8".to_owned(),
            provider,
            collate: "it's.utf8".to_owned(),
            ctype: "C".to_owned(),
            locale: locale.map(str::to_owned),
            rules: rules.map(str::to_owned),
            size_bytes: Some(1),
        }
    }

    #[test]
    fn a_database_is_made_like_the_one_the_copy_came_from_or_not_at_all() {
        let plain = "ENCODING 'UTF8' LC_COLLATE 'it''s.utf8' LC_CTYPE 'C'";
        let libc = shape(Provider::Libc, None, None);
        let icu = shape(Provider::Icu, Some("de"), None);
        let ruled = shape(Provider::Icu, Some("de"), Some("&a < b"));
        let builtin = shape(Provider::Builtin, Some("C.UTF-8"), None);
        for (shape, version, tail) in [
            (&libc, 140_013, ""),
            (&libc, 170_002, " LOCALE_PROVIDER libc"),
            (&icu, 150_004, " LOCALE_PROVIDER icu ICU_LOCALE 'de'"),
            (
                &ruled,
                160_001,
                " LOCALE_PROVIDER icu ICU_LOCALE 'de' ICU_RULES '&a < b'",
            ),
            (
                &builtin,
                170_002,
                " LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8'",
            ),
        ] {
            let kind = kind(Some(shape), version).unwrap();
            assert_eq!(kind, format!("{plain}{tail}"));
        }
        assert_eq!(kind(None, 140_000).unwrap(), "ENCODING 'UTF8'");
        for (shape, version) in [(&icu, 140_013), (&ruled, 150_004), (&builtin, 160_001)] {
            let refused = kind(Some(shape), version).unwrap_err();
            assert_eq!(refused.key(), RESTORE_VERSION);
        }
    }

    #[test]
    fn the_line_of_pg_hba_names_the_address_the_server_sees() {
        let secured = Tls::Verify { ca: None };
        for (tls, address, line) in [
            (
                &secured,
                "10.0.0.9",
                "hostssl all all 10.0.0.9/32 scram-sha-256",
            ),
            (
                &Tls::Off,
                "10.0.0.9",
                "host all all 10.0.0.9/32 scram-sha-256",
            ),
            (
                &secured,
                "fd00::9",
                "hostssl all all fd00::9/128 scram-sha-256",
            ),
        ] {
            assert_eq!(admission(tls, address), line);
        }
    }
}
