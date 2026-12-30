use keel::prelude::*;

use super::refusal::Refusal;
use super::{JobKind, interrupted};
use crate::errors::{
    IMAGE_DAMAGED, IMAGE_FETCH, IMAGE_FORMAT, IMAGE_ROOM, IMAGE_SIZE, UNAVAILABLE,
};

const MORE: &str = "the log of the job says more";

pub(super) fn explained(step: JobKind, state: &JobState, most_bytes: u64, scarce: bool) -> Refusal {
    let reason = state.reason.as_deref().unwrap_or_default();
    match (state.phase, reason) {
        (JobPhase::Failed, "exit 126" | "exit 127") => {
            return Refusal::new(UNAVAILABLE, "the node misses a program the job needs");
        }
        (JobPhase::Failed, "signal TERM" | "signal KILL") => {
            return interrupted("the job was stopped from outside");
        }
        (JobPhase::Failed, _) => {}
        _ => return interrupted("the job ended without a result"),
    }
    match step {
        JobKind::ImageFetch => fetch(reason, most_bytes, scarce),
        JobKind::ImageDigest | JobKind::ImageInspect | JobKind::ImageConvert
            if reason == "exit 122" =>
        {
            full()
        }
        JobKind::ImageDigest => {
            interrupted(&format!("the file was not summed up ({reason}), {MORE}"))
        }
        JobKind::ImageInspect if reason == "exit 120" => {
            Refusal::new(IMAGE_FORMAT, "the image is of another format than named")
        }
        JobKind::ImageConvert if reason == "exit 121" => big(most_bytes, scarce),
        JobKind::ImageInspect | JobKind::ImageConvert => Refusal::new(
            IMAGE_DAMAGED,
            format!("qemu-img cannot read the image ({reason}), {MORE}"),
        ),
    }
}

pub(super) fn full() -> Refusal {
    Refusal::new(IMAGE_ROOM, "the storage has no room for the image")
}

fn fetch(reason: &str, most_bytes: u64, scarce: bool) -> Refusal {
    let why = match reason {
        "exit 63" | "signal XFSZ" => return big(most_bytes, scarce),
        "exit 23" => return full(),
        "exit 26" => return at_fault("does not give curl what to ask for", reason),
        "exit 27" => return at_fault("has no memory for curl", reason),
        "exit 77" => return at_fault("has no root certificates curl can read", reason),
        "exit 47" => "the server names another place for the file, and the node goes to none",
        "exit 22" => "the server answers with an error",
        "exit 5" | "exit 6" | "exit 7" => "the server is not reached",
        "exit 28" | "run_time" => "the server is too slow",
        "exit 35" | "exit 60" => "the server does not prove with a certificate that it is the host",
        "exit 18" | "exit 52" | "exit 55" | "exit 56" | "exit 92" => {
            "the server broke the connection off"
        }
        _ => "the download failed",
    };
    Refusal::new(IMAGE_FETCH, format!("{why} ({reason}), {MORE}"))
}

fn at_fault(what: &str, reason: &str) -> Refusal {
    Refusal::new(UNAVAILABLE, format!("the node {what} ({reason}), {MORE}"))
}

fn big(most_bytes: u64, scarce: bool) -> Refusal {
    let most = most_bytes >> 20;
    if scarce {
        Refusal::new(
            IMAGE_ROOM,
            format!(
                "the image is over {most} MiB, the part of the free room of the storage one image may take"
            ),
        )
    } else {
        Refusal::new(
            IMAGE_SIZE,
            format!("images.size_mib: the image is over {most} MiB"),
        )
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::Utc;

    use super::*;
    use crate::errors::IMAGE_INTERRUPTED;

    fn key(step: JobKind, phase: JobPhase, reason: Option<&str>, scarce: bool) -> &'static str {
        let mut state = JobState::new(phase, Utc::now());
        state.reason = reason.map(str::to_owned);
        explained(step, &state, 5 << 20, scarce).key
    }

    #[test]
    fn how_a_job_failed_tells_what_is_wrong_with_the_server_the_image_or_the_node() {
        use JobKind::{ImageConvert, ImageDigest, ImageFetch, ImageInspect};

        for (step, reason, expected) in [
            (ImageFetch, "exit 22", IMAGE_FETCH),
            (ImageFetch, "exit 47", IMAGE_FETCH),
            (ImageFetch, "exit 60", IMAGE_FETCH),
            (ImageFetch, "run_time", IMAGE_FETCH),
            (ImageFetch, "exit 99", IMAGE_FETCH),
            (ImageFetch, "exit 63", IMAGE_SIZE),
            (ImageFetch, "signal XFSZ", IMAGE_SIZE),
            (ImageFetch, "exit 23", IMAGE_ROOM),
            (ImageFetch, "exit 26", UNAVAILABLE),
            (ImageFetch, "exit 27", UNAVAILABLE),
            (ImageFetch, "exit 77", UNAVAILABLE),
            (ImageFetch, "signal TERM", IMAGE_INTERRUPTED),
            (ImageDigest, "exit 1", IMAGE_INTERRUPTED),
            (ImageDigest, "exit 122", IMAGE_ROOM),
            (ImageInspect, "exit 120", IMAGE_FORMAT),
            (ImageInspect, "exit 1", IMAGE_DAMAGED),
            (ImageInspect, "exit 122", IMAGE_ROOM),
            (ImageInspect, "memory", IMAGE_DAMAGED),
            (ImageConvert, "exit 121", IMAGE_SIZE),
            (ImageConvert, "exit 122", IMAGE_ROOM),
            (ImageConvert, "signal SEGV", IMAGE_DAMAGED),
            (ImageConvert, "exit 127", UNAVAILABLE),
        ] {
            let told = key(step, JobPhase::Failed, Some(reason), false);
            assert_eq!(told, expected, "{step:?} {reason}");
        }
        for (step, reason) in [(ImageFetch, "exit 63"), (ImageConvert, "exit 121")] {
            let told = key(step, JobPhase::Failed, Some(reason), true);
            assert_eq!(told, IMAGE_ROOM);
        }
        for phase in [JobPhase::Lost, JobPhase::Cancelled] {
            assert_eq!(key(ImageConvert, phase, None, false), IMAGE_INTERRUPTED);
        }
    }
}
