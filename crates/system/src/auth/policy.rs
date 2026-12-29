use keel_sdk::chrono::Duration;
use keel_sdk::{Call, Db, Id, Result, SettingsSource};

use super::limits::LockoutPolicy;
use super::session::Lifetime;

pub const SETTING_PASSWORD_MIN_LENGTH: &str = "auth.password.min_length";
pub const SETTING_SESSION_IDLE_MINUTES: &str = "auth.session.idle_minutes";
pub const SETTING_SESSION_ABSOLUTE_HOURS: &str = "auth.session.absolute_hours";
pub const SETTING_SESSION_REMEMBER_DAYS: &str = "auth.session.remember_days";
pub const SETTING_SESSION_REMEMBER_MAX_DAYS: &str = "auth.session.remember_max_days";
pub const SETTING_LOCKOUT_THRESHOLD: &str = "auth.lockout.threshold";
pub const SETTING_LOCKOUT_MINUTES: &str = "auth.lockout.minutes";
pub const SETTING_RATE_GUEST_PER_MINUTE: &str = "auth.rate.guest_per_minute";

pub async fn min_length<P>(call: &Call<P>) -> Result<u32> {
    call.setting(SETTING_PASSWORD_MIN_LENGTH).await
}

pub async fn lockout_policy<P>(call: &Call<P>) -> Result<LockoutPolicy> {
    let threshold: u32 = call.setting(SETTING_LOCKOUT_THRESHOLD).await?;
    let minutes: u32 = call.setting(SETTING_LOCKOUT_MINUTES).await?;
    Ok(LockoutPolicy::new(threshold, i64::from(minutes)))
}

async fn kept<P>(call: &Call<P>) -> Result<(u32, u32)> {
    let idle: u32 = call.setting(SETTING_SESSION_REMEMBER_DAYS).await?;
    let absolute: u32 = call.setting(SETTING_SESSION_REMEMBER_MAX_DAYS).await?;
    Ok((idle.min(absolute), absolute))
}

pub async fn remember_days<P>(call: &Call<P>) -> Result<u32> {
    kept(call).await.map(|(idle, _)| idle)
}

pub async fn lifetime<P>(call: &Call<P>, remember: bool) -> Result<Lifetime> {
    if remember {
        let (idle, absolute) = kept(call).await?;
        if idle > 0 {
            return Ok(Lifetime {
                idle: Duration::days(i64::from(idle)),
                absolute: Duration::days(i64::from(absolute)),
                remembered: true,
            });
        }
    }
    let idle: u32 = call.setting(SETTING_SESSION_IDLE_MINUTES).await?;
    let absolute: u32 = call.setting(SETTING_SESSION_ABSOLUTE_HOURS).await?;
    Ok(Lifetime {
        idle: Duration::minutes(i64::from(idle)),
        absolute: Duration::hours(i64::from(absolute)),
        remembered: false,
    })
}

pub async fn idle_of(
    settings: &dyn SettingsSource,
    account: Id,
    remembered: bool,
    db: &Db,
) -> Result<Duration> {
    if remembered {
        let idle = whole(settings, SETTING_SESSION_REMEMBER_DAYS, account, db).await?;
        let absolute = whole(settings, SETTING_SESSION_REMEMBER_MAX_DAYS, account, db).await?;
        let days = idle.min(absolute).unwrap_or(0);
        if days > 0 {
            return Ok(Duration::days(days));
        }
    }
    let minutes = whole(settings, SETTING_SESSION_IDLE_MINUTES, account, db)
        .await?
        .unwrap_or(super::session::IDLE_MINUTES);
    Ok(Duration::minutes(minutes))
}

async fn whole(
    settings: &dyn SettingsSource,
    key: &str,
    account: Id,
    db: &Db,
) -> Result<Option<i64>> {
    Ok(settings
        .resolve(key, account, db)
        .await?
        .and_then(|value| value.as_u64())
        .and_then(|value| i64::try_from(value).ok()))
}
