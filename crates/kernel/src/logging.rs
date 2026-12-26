use std::error::Error;

use tracing::Subscriber;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::{ParseError, filter_fn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

use crate::config::{Log, LogFormat};
use crate::logs;

const WRITE_CONTENT: [&str; 2] = ["tungstenite", "tokio_tungstenite"];

#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    #[error("the value of \"log.level\" is not a log filter: {0}")]
    Level(#[from] ParseError),
    #[error("logging could not be initialised: {0}")]
    Init(#[source] Box<dyn Error + Send + Sync>),
}

fn filter(log: &Log) -> Result<EnvFilter, LoggingError> {
    Ok(EnvFilter::try_new(&log.level)?)
}

fn writes_content(target: &str) -> bool {
    let library = target.split_once("::").map_or(target, |(root, _)| root);
    WRITE_CONTENT.contains(&library)
}

pub fn filtered(
    log: &Log,
) -> Result<impl Subscriber + for<'span> LookupSpan<'span> + Send + Sync + use<>, LoggingError> {
    Ok(tracing_subscriber::registry()
        .with(filter(log)?)
        .with(filter_fn(|metadata| !writes_content(metadata.target()))))
}

pub fn init(log: &Log) -> Result<(), LoggingError> {
    let layers = filtered(log)?.with(logs::layer());
    match log.format {
        LogFormat::Json => layers
            .with(tracing_subscriber::fmt::layer().json())
            .try_init(),
        LogFormat::Text => layers.with(tracing_subscriber::fmt::layer()).try_init(),
    }
    .map_err(|error| LoggingError::Init(Box::new(error)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_log_key_is_a_valid_filter() {
        assert_eq!(filter(&Log::default()).unwrap().to_string(), "info");
    }

    #[test]
    fn a_per_target_level_is_accepted() {
        let log = Log {
            level: "info,keel_kernel=debug".to_owned(),
            format: LogFormat::Text,
        };
        let filter = filter(&log).unwrap();
        assert!(filter.to_string().contains("keel_kernel=debug"));
    }

    #[test]
    fn a_broken_level_fails_naming_the_key() {
        let log = Log {
            level: "info,=".to_owned(),
            format: LogFormat::Json,
        };
        let error = filter(&log).unwrap_err();
        assert!(matches!(error, LoggingError::Level(_)));
        assert!(error.to_string().contains("log.level"), "{error}");
    }

    #[test]
    fn no_level_lets_out_what_a_library_writes_of_the_content_of_a_connection() {
        for level in [
            "trace",
            "tungstenite=trace,keel_kernel=trace",
            "tungstenite::protocol=trace,tokio_tungstenite=trace,keel_kernel=trace",
        ] {
            let log = Log {
                level: level.to_owned(),
                format: LogFormat::Text,
            };
            tracing::subscriber::with_default(filtered(&log).unwrap(), || {
                use tracing::Level;
                assert!(!tracing::enabled!(target: "tungstenite", Level::ERROR));
                assert!(!tracing::enabled!(target: "tungstenite::protocol", Level::TRACE));
                assert!(!tracing::enabled!(target: "tokio_tungstenite::compat", Level::TRACE));
                assert!(tracing::enabled!(target: "keel_kernel::http", Level::TRACE));
            });
        }
    }

    #[test]
    fn logging_initialises_once_per_process_and_feeds_the_ring() {
        let log = Log {
            level: "warn".to_owned(),
            format: LogFormat::Text,
        };
        init(&log).unwrap();
        assert!(matches!(init(&log), Err(LoggingError::Init(_))));
        tracing::warn!(probe = "ring", "the ring receives what the filter admits");
        tracing::info!(probe = "ring", "the filter drops this line");
        let tail = logs::ring().tail(logs::CAPACITY, None);
        assert!(
            tail.iter()
                .any(|entry| entry.message == "the ring receives what the filter admits"),
            "{tail:?}"
        );
        assert!(
            tail.iter()
                .all(|entry| entry.message != "the filter drops this line"),
            "{tail:?}"
        );
    }
}
