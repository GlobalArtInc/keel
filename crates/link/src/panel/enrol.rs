use std::net::SocketAddr;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Instant, sleep, timeout};

use super::pace::Pace;
use super::places::{Newcomer, Place, newcomer};
use super::{Applied, Panel, foreign};
use crate::message::{Apply, EnrolRefusal, EnrolReply, EnrolRequest, LineError};
use crate::talk::{Talk, millis};

pub(super) async fn serve<IO>(panel: &Panel, stream: IO, from: SocketAddr)
where
    IO: AsyncRead + AsyncWrite,
{
    let entered = panel
        .newcomers
        .enter(|crowd| newcomer(crowd, from.ip(), &panel.limits));
    let Some((place, evicted)) = entered else {
        tracing::warn!(%from, "a server was turned away: as many as may wait already do");
        return;
    };
    let mut talk = Talk::new(stream);
    let ended = tokio::select! {
        ended = attend(panel, &mut talk, from, &place) => ended,
        _ = evicted => {
            tracing::debug!(%from, "a server that enrols gave its place to another connection");
            return;
        }
    };
    drop(place);
    match ended {
        Ok(()) => talk.farewell(panel.limits.farewell).await,
        Err(error) => tracing::debug!(%from, %error, "a server that enrols went away"),
    }
}

async fn attend<IO>(
    panel: &Panel,
    talk: &mut Talk<IO>,
    from: SocketAddr,
    place: &Place<Newcomer>,
) -> Result<(), LineError>
where
    IO: AsyncRead + AsyncWrite,
{
    let mut unknown = Pace::of_unknown();
    let asking = application(talk, &mut unknown);
    let Ok(asked) = timeout(panel.limits.application, asking).await else {
        tracing::debug!(%from, "a server that enrols did not say what it wants in time");
        return Ok(());
    };
    let Some(asked) = asked? else {
        tracing::debug!(%from, "a server that enrols said something else");
        return Ok(());
    };
    let since = Instant::now();
    let mut told: Option<Instant> = None;
    loop {
        let mut asked = asked.clone();
        let waited = i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX);
        asked.time = asked.time.saturating_add(waited);
        let key = asked.public_key.fingerprint();
        match panel.gate.apply(asked, from).await {
            Applied::Waiting => {}
            Applied::Approved(approved) => return talk.say(&EnrolReply::Approved(approved)).await,
            Applied::Refused(reason) => {
                if reason == EnrolRefusal::Key {
                    sleep(panel.limits.wrong_key).await;
                }
                return talk.say(&EnrolReply::Refused { reason }).await;
            }
        }
        if told.is_none_or(|told| told.elapsed() >= panel.limits.waiting) {
            place.waits(key);
            let time = millis(panel.tls.now());
            talk.say(&EnrolReply::Waiting { time }).await?;
            told = Some(Instant::now());
        }
        tokio::select! {
            () = sleep(panel.limits.decision) => {}
            silent = silence(talk, &mut unknown) => return silent,
        }
    }
}

async fn application<IO>(
    talk: &mut Talk<IO>,
    unknown: &mut Pace,
) -> Result<Option<Apply>, LineError>
where
    IO: AsyncRead + AsyncWrite,
{
    loop {
        match talk.next::<EnrolRequest>().await? {
            Some(EnrolRequest::Apply(asked)) => return Ok(Some(*asked).filter(is_plain)),
            Some(EnrolRequest::Unknown) if unknown.allows() => {}
            Some(EnrolRequest::Unknown) | None => return Ok(None),
        }
    }
}

async fn silence<IO>(talk: &mut Talk<IO>, unknown: &mut Pace) -> Result<(), LineError>
where
    IO: AsyncRead + AsyncWrite,
{
    while let Some(EnrolRequest::Unknown) = talk.next().await?
        && unknown.allows()
    {}
    Ok(())
}

fn is_plain(asked: &Apply) -> bool {
    let kept = asked
        .keep
        .as_ref()
        .map_or(["", ""], |kept| [&kept.node, &kept.instance]);
    [
        asked.key.expose(),
        &asked.name,
        &asked.os,
        &asked.version,
        &asked.arch,
        &asked.boot,
    ]
    .into_iter()
    .chain(kept)
    .all(foreign::is_plain)
}
