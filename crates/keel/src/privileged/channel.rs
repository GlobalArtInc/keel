use std::error::Error;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keel_kernel::tls;
use keel_release::{Digest, Hasher};
use tokio::io::AsyncWriteExt;

use super::outcome::one_line;
use crate::VERSION;
use crate::error::describe;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const REDIRECT_LIMIT: usize = 10;
const RETRY_PAUSES: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(5)];
const RETRY_WITHIN: Duration = Duration::from_secs(600);

pub(crate) enum Source {
    Directory(PathBuf),
    Http {
        base: String,
        client: reqwest::Client,
        pauses: [Duration; RETRY_PAUSES.len()],
        retry_until: Instant,
    },
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SourceError {
    #[error(
        "the channel \"{0}\" is neither an https:// URL, a file:// URL nor an absolute directory"
    )]
    Shape(String),
    #[error(
        "the channel \"{0}\" is plain http, which a release channel is not read over; --insecure-rehearsal-channel admits it for a rehearsal"
    )]
    PlainHttp(String),
    #[error("the channel directory {0} does not exist")]
    NoDirectory(PathBuf),
    #[error("the http client could not be built: {0}")]
    Client(#[source] reqwest::Error),
    #[error("could not fetch {location}: {source}")]
    Fetch {
        location: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("{location} answered {status}")]
    Status {
        location: String,
        status: reqwest::StatusCode,
    },
    #[error("could not read {location}: {source}")]
    Read {
        location: String,
        #[source]
        source: io::Error,
    },
    #[error("{location} is not in the channel")]
    Missing { location: String },
    #[error("{location} is over {limit} bytes")]
    TooLarge { location: String, limit: u64 },
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl SourceError {
    fn is_transient(&self) -> bool {
        match self {
            SourceError::Fetch { source, .. } => {
                !(source.is_builder() || source.is_redirect() || breaks_the_protocol(source))
            }
            SourceError::Status { status, .. } => {
                status.is_server_error() || *status == reqwest::StatusCode::TOO_MANY_REQUESTS
            }
            _ => false,
        }
    }
}

fn breaks_the_protocol(error: &(dyn Error + 'static)) -> bool {
    let mut next = Some(error);
    while let Some(cause) = next {
        next = cause.source();
        if let Some(failed) = cause.downcast_ref::<io::Error>() {
            if failed.kind() == io::ErrorKind::InvalidData {
                return true;
            }
            if let Some(inner) = failed.get_ref() {
                next = Some(inner);
            }
        }
    }
    false
}

fn plain_http_allowed(insecure_rehearsal: bool, base: &str) -> bool {
    insecure_rehearsal && base.starts_with("http://")
}

fn redirect_refusal(
    from: &reqwest::Url,
    to: &reqwest::Url,
    allow_plain_http: bool,
) -> Option<&'static str> {
    let scheme_kept = to.scheme() == "https" || (allow_plain_http && to.scheme() == "http");
    if !scheme_kept {
        return Some("the redirect leaves https");
    }
    if from.host_str() != to.host_str()
        || from.port_or_known_default() != to.port_or_known_default()
    {
        return Some("the redirect changes the host");
    }
    None
}

fn redirect_policy(allow_plain_http: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= REDIRECT_LIMIT {
            return attempt.error(format!("more than {REDIRECT_LIMIT} redirects"));
        }
        let Some(from) = attempt.previous().last() else {
            return attempt.error("a redirect without a request before it");
        };
        match redirect_refusal(from, attempt.url(), allow_plain_http) {
            Some(reason) => {
                let message = format!("{reason}: {from} to {}", attempt.url());
                attempt.error(message)
            }
            None => attempt.follow(),
        }
    })
}

impl Source {
    pub(crate) fn parse(value: &str, insecure_rehearsal: bool) -> Result<Self, SourceError> {
        if let Some(path) = value.strip_prefix("file://") {
            return Self::directory(Path::new(path));
        }
        if value.starts_with('/') {
            return Self::directory(Path::new(value));
        }
        if value.starts_with("http://") && !insecure_rehearsal {
            return Err(SourceError::PlainHttp(value.to_owned()));
        }
        if value.starts_with("https://") || value.starts_with("http://") {
            let mut base = value.to_owned();
            if !base.ends_with('/') {
                base.push('/');
            }
            tls::install_provider();
            let client = reqwest::Client::builder()
                .user_agent(format!("keel/{VERSION}"))
                .connect_timeout(CONNECT_TIMEOUT)
                .read_timeout(READ_TIMEOUT)
                .redirect(redirect_policy(plain_http_allowed(
                    insecure_rehearsal,
                    &base,
                )))
                .build()
                .map_err(SourceError::Client)?;
            return Ok(Source::Http {
                base,
                client,
                pauses: RETRY_PAUSES,
                retry_until: Instant::now() + RETRY_WITHIN,
            });
        }
        Err(SourceError::Shape(value.to_owned()))
    }

    fn directory(path: &Path) -> Result<Self, SourceError> {
        if !path.is_dir() {
            return Err(SourceError::NoDirectory(path.to_owned()));
        }
        Ok(Source::Directory(path.to_owned()))
    }

    fn location(&self, relative: &str) -> String {
        match self {
            Source::Directory(dir) => dir.join(relative).display().to_string(),
            Source::Http { base, .. } => format!("{base}{relative}"),
        }
    }

    async fn retried<T>(
        &self,
        mut attempt: impl AsyncFnMut() -> Result<T, SourceError>,
    ) -> Result<T, SourceError> {
        let Source::Http {
            pauses,
            retry_until,
            ..
        } = self
        else {
            return attempt().await;
        };
        for (made, pause) in (1..).zip(pauses) {
            let error = match attempt().await {
                Err(error) if error.is_transient() && Instant::now() + *pause <= *retry_until => {
                    error
                }
                settled => return settled,
            };
            eprintln!(
                "update: attempt {made} of {} failed, the next one starts in {}s: {}",
                pauses.len() + 1,
                pause.as_secs(),
                one_line(&describe(&error))
            );
            tokio::time::sleep(*pause).await;
        }
        attempt().await
    }

    pub(crate) async fn fetch(&self, relative: &str, limit: u64) -> Result<Vec<u8>, SourceError> {
        self.retried(async || self.fetch_once(relative, limit).await)
            .await
    }

    pub(crate) async fn fetch_to(
        &self,
        relative: &str,
        dest: &Path,
        limit: u64,
    ) -> Result<Digest, SourceError> {
        self.retried(async || self.fetch_to_once(relative, dest, limit).await)
            .await
    }

    async fn fetch_once(&self, relative: &str, limit: u64) -> Result<Vec<u8>, SourceError> {
        let location = self.location(relative);
        match self {
            Source::Directory(dir) => {
                let path = dir.join(relative);
                let metadata = tokio::fs::metadata(&path)
                    .await
                    .map_err(|source| missing_or_read(source, &location))?;
                if metadata.len() > limit {
                    return Err(SourceError::TooLarge { location, limit });
                }
                tokio::fs::read(&path)
                    .await
                    .map_err(|source| missing_or_read(source, &location))
            }
            Source::Http { client, .. } => {
                let mut response = self.get(client, &location).await?;
                let mut bytes = Vec::new();
                while let Some(chunk) =
                    response
                        .chunk()
                        .await
                        .map_err(|source| SourceError::Fetch {
                            location: location.clone(),
                            source,
                        })?
                {
                    if bytes.len() as u64 + chunk.len() as u64 > limit {
                        return Err(SourceError::TooLarge { location, limit });
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(bytes)
            }
        }
    }

    async fn fetch_to_once(
        &self,
        relative: &str,
        dest: &Path,
        limit: u64,
    ) -> Result<Digest, SourceError> {
        let location = self.location(relative);
        let write_failed = |source| SourceError::Write {
            path: dest.to_owned(),
            source,
        };
        let mut file = tokio::fs::File::create(dest).await.map_err(write_failed)?;
        let mut hasher = Hasher::default();
        let mut written = 0u64;
        match self {
            Source::Directory(dir) => {
                let path = dir.join(relative);
                let mut source = tokio::fs::File::open(&path)
                    .await
                    .map_err(|source| missing_or_read(source, &location))?;
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    let read = tokio::io::AsyncReadExt::read(&mut source, &mut buffer)
                        .await
                        .map_err(|source| SourceError::Read {
                            location: location.clone(),
                            source,
                        })?;
                    if read == 0 {
                        break;
                    }
                    written += read as u64;
                    if written > limit {
                        return Err(SourceError::TooLarge { location, limit });
                    }
                    hasher.update(&buffer[..read]);
                    file.write_all(&buffer[..read])
                        .await
                        .map_err(write_failed)?;
                }
            }
            Source::Http { client, .. } => {
                let mut response = self.get(client, &location).await?;
                loop {
                    let chunk = match response.chunk().await {
                        Ok(Some(chunk)) => chunk,
                        Ok(None) => break,
                        Err(source) => {
                            file.flush().await.map_err(write_failed)?;
                            return Err(SourceError::Fetch { location, source });
                        }
                    };
                    written += chunk.len() as u64;
                    if written > limit {
                        return Err(SourceError::TooLarge { location, limit });
                    }
                    hasher.update(&chunk);
                    file.write_all(&chunk).await.map_err(write_failed)?;
                }
            }
        }
        file.flush().await.map_err(write_failed)?;
        Ok(hasher.finish())
    }

    async fn get(
        &self,
        client: &reqwest::Client,
        location: &str,
    ) -> Result<reqwest::Response, SourceError> {
        let response = client
            .get(location)
            .send()
            .await
            .map_err(|source| SourceError::Fetch {
                location: location.to_owned(),
                source,
            })?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(SourceError::Missing {
                location: location.to_owned(),
            });
        }
        if !status.is_success() {
            return Err(SourceError::Status {
                location: location.to_owned(),
                status,
            });
        }
        Ok(response)
    }
}

fn missing_or_read(source: io::Error, location: &str) -> SourceError {
    if source.kind() == io::ErrorKind::NotFound {
        SourceError::Missing {
            location: location.to_owned(),
        }
    } else {
        SourceError::Read {
            location: location.to_owned(),
            source,
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Directory(dir) => write!(f, "{}", dir.display()),
            Source::Http { base, .. } => f.write_str(base),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn the_channel_value_is_a_directory_or_an_http_base_ending_in_a_slash() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().display().to_string();
        assert!(
            matches!(Source::parse(&text, false).unwrap(), Source::Directory(path) if path == dir.path())
        );
        assert!(matches!(
            Source::parse(&format!("file://{text}"), false).unwrap(),
            Source::Directory(path) if path == dir.path()
        ));
        assert!(matches!(
            Source::parse("/nowhere/at/all", false),
            Err(SourceError::NoDirectory(_))
        ));
        assert!(matches!(
            Source::parse("https://dl.globalart.hu/keel", false).unwrap(),
            Source::Http { base, .. } if base == "https://dl.globalart.hu/keel/"
        ));
        assert!(matches!(
            Source::parse("ftp://dl.globalart.hu/keel/", false),
            Err(SourceError::Shape(value)) if value == "ftp://dl.globalart.hu/keel/"
        ));
        assert!(matches!(
            Source::parse("relative/dir", false),
            Err(SourceError::Shape(_))
        ));
        assert_eq!(
            Source::parse("https://dl.globalart.hu/keel/", false)
                .unwrap()
                .to_string(),
            "https://dl.globalart.hu/keel/"
        );
    }

    #[test]
    fn a_plain_http_channel_is_refused_without_the_rehearsal_flag() {
        for address in ["http://127.0.0.1:8080/keel", "http://dl.globalart.hu/keel/"] {
            assert!(matches!(
                Source::parse(address, false),
                Err(SourceError::PlainHttp(value)) if value == address
            ));
        }
        assert!(matches!(
            Source::parse("http://127.0.0.1:8080/keel", true).unwrap(),
            Source::Http { base, .. } if base == "http://127.0.0.1:8080/keel/"
        ));
        assert!(Source::parse("https://dl.globalart.hu/keel", true).is_ok());
        assert!(matches!(
            Source::parse("ftp://dl.globalart.hu/keel/", true),
            Err(SourceError::Shape(_))
        ));
        let dir = tempfile::tempdir().unwrap();
        assert!(Source::parse(&dir.path().display().to_string(), false).is_ok());
    }

    #[test]
    fn a_redirect_off_https_or_to_another_host_is_refused_and_a_rehearsal_lifts_plain_http_alone() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        let from = url("https://dl.globalart.hu/keel/stable/manifest.json");
        assert_eq!(
            redirect_refusal(
                &from,
                &url("https://dl.globalart.hu/other/manifest.json"),
                false
            ),
            None
        );
        assert_eq!(
            redirect_refusal(
                &from,
                &url("http://dl.globalart.hu/keel/stable/manifest.json"),
                false
            ),
            Some("the redirect leaves https")
        );
        assert_eq!(
            redirect_refusal(
                &from,
                &url("https://mirror.example.org/keel/stable/manifest.json"),
                false
            ),
            Some("the redirect changes the host")
        );
        assert_eq!(
            redirect_refusal(
                &from,
                &url("https://dl.globalart.hu:8443/keel/stable/manifest.json"),
                false
            ),
            Some("the redirect changes the host")
        );
        assert!(!plain_http_allowed(true, "https://dl.globalart.hu/keel/"));
        assert!(!plain_http_allowed(false, "http://127.0.0.1:8080/keel/"));
        assert!(plain_http_allowed(true, "http://127.0.0.1:8080/keel/"));
        assert_eq!(
            redirect_refusal(
                &from,
                &url("http://dl.globalart.hu/keel/stable/manifest.json"),
                plain_http_allowed(true, "https://dl.globalart.hu/keel/")
            ),
            Some("the redirect leaves https"),
            "the rehearsal setting with an https channel does not admit a redirect to http"
        );
        let rehearsal = url("http://127.0.0.1:8080/keel/stable/manifest.json");
        assert_eq!(
            redirect_refusal(&rehearsal, &url("http://127.0.0.1:8080/other"), true),
            None
        );
        assert_eq!(
            redirect_refusal(&rehearsal, &url("http://127.0.0.1:8080/other"), false),
            Some("the redirect leaves https")
        );
        assert_eq!(
            redirect_refusal(&rehearsal, &url("http://localhost:8080/other"), true),
            Some("the redirect changes the host")
        );
        assert_eq!(
            redirect_refusal(&rehearsal, &url("http://127.0.0.1:9090/other"), true),
            Some("the redirect changes the host")
        );
    }

    fn serve_redirects() -> std::net::SocketAddr {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                std::thread::spawn(move || {
                    let mut buffer = [0u8; 2048];
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let redirect = |host: &str| {
                        format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{host}:{}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            addr.port()
                        )
                    };
                    let response = match path.as_str() {
                        "/final" => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned(),
                        "/same" => redirect("127.0.0.1"),
                        "/other" => redirect("localhost"),
                        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                    };
                    let _ = stream.write_all(response.as_bytes());
                });
            }
        });
        addr
    }

    fn serve_in_turn(answers: Vec<Vec<u8>>) -> (Source, Arc<AtomicUsize>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = asked.clone();
        std::thread::spawn(move || {
            for (stream, answer) in listener.incoming().zip(answers) {
                let Ok(mut stream) = stream else { continue };
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = stream.read(&mut [0u8; 2048]);
                let _ = stream.write_all(&answer);
            }
        });
        let mut source = Source::parse(&format!("http://{addr}/"), true).unwrap();
        if let Source::Http { pauses, .. } = &mut source {
            assert_eq!(*pauses, [Duration::from_secs(2), Duration::from_secs(5)]);
            *pauses = [Duration::ZERO; 2];
        }
        (source, asked)
    }

    fn answer(status: &str, length: usize, body: &[u8]) -> Vec<u8> {
        let mut answer =
            format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                .into_bytes();
        answer.extend_from_slice(body);
        answer
    }

    #[tokio::test]
    async fn a_download_cut_in_the_middle_starts_over_and_gives_up_after_three_attempts() {
        let archive: Vec<u8> = (0..200_000u32).map(|index| index as u8).collect();
        let whole = answer("200 OK", archive.len(), &archive);
        let mut other = archive.clone();
        other.reverse();
        let cut = answer("200 OK", archive.len(), &other[..150_000]);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("archive");

        let (source, asked) = serve_in_turn(vec![cut.clone(), whole.clone()]);
        let digest = source.fetch_to("archive", &dest, 1 << 20).await.unwrap();
        assert_eq!(digest, Digest::of(&archive));
        assert_eq!(std::fs::read(&dest).unwrap(), archive);
        assert_eq!(asked.load(Ordering::SeqCst), 2);

        let (source, asked) = serve_in_turn(vec![cut.clone(), cut.clone(), cut, whole]);
        assert!(matches!(
            source.fetch_to("archive", &dest, 1 << 20).await,
            Err(SourceError::Fetch { .. })
        ));
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_busy_answer_is_asked_again_and_a_refusal_is_not() {
        let whole = answer("200 OK", 2, b"ok");
        let empty = |status: &str| answer(status, 0, b"");

        let (source, asked) = serve_in_turn(vec![
            empty("503 Service Unavailable"),
            empty("429 Too Many Requests"),
            whole.clone(),
        ]);
        assert_eq!(source.fetch("head", 1024).await.unwrap(), b"ok");
        assert_eq!(asked.load(Ordering::SeqCst), 3);

        let (mut source, asked) =
            serve_in_turn(vec![empty("503 Service Unavailable"), whole.clone()]);
        if let Source::Http { retry_until, .. } = &mut source {
            assert!(*retry_until > Instant::now() + RETRY_WITHIN - Duration::from_secs(60));
            *retry_until = Instant::now();
        }
        assert!(matches!(
            source.fetch("head", 1024).await,
            Err(SourceError::Status { .. })
        ));
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        for (first, limit) in [
            (empty("404 Not Found"), 1024),
            (empty("403 Forbidden"), 1024),
            (whole.clone(), 1),
        ] {
            let (source, asked) = serve_in_turn(vec![first, whole.clone()]);
            assert!(source.fetch("head", limit).await.is_err());
            assert_eq!(asked.load(Ordering::SeqCst), 1);
        }

        let refused = io::Error::other(io::Error::new(io::ErrorKind::InvalidData, "bad cert"));
        assert!(breaks_the_protocol(&refused));
        let cut = io::Error::other(io::Error::new(io::ErrorKind::UnexpectedEof, "cut"));
        assert!(!breaks_the_protocol(&cut));
    }

    fn chain(error: &dyn std::error::Error) -> String {
        crate::error::describe(error)
    }

    #[tokio::test]
    async fn a_real_client_follows_a_redirect_only_where_its_policy_allows_it() {
        tls::install_provider();
        let addr = serve_redirects();
        let base = format!("http://{addr}/");

        let strict = reqwest::Client::builder()
            .redirect(redirect_policy(false))
            .build()
            .unwrap();
        let refused = strict.get(format!("{base}same")).send().await.unwrap_err();
        assert!(refused.is_redirect());
        assert!(
            chain(&refused).contains("the redirect leaves https"),
            "{}",
            chain(&refused)
        );

        let source = Source::parse(&base, true).unwrap();
        assert_eq!(source.fetch("same", 1024).await.unwrap(), b"ok");
        let error = source.fetch("other", 1024).await.unwrap_err();
        let text = chain(&crate::privileged::PrivilegedError::from(
            crate::privileged::update::UpdateError::from(error),
        ));
        assert!(text.contains("could not fetch"), "{text}");
        assert!(
            text.contains("the redirect changes the host"),
            "the text that reaches the operator names the refused redirect: {text}"
        );
    }

    #[tokio::test]
    async fn a_directory_channel_answers_its_files_within_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("stable")).unwrap();
        std::fs::write(dir.path().join("stable/manifest.json"), b"head").unwrap();
        let source = Source::parse(&dir.path().display().to_string(), false).unwrap();
        assert_eq!(
            source.fetch("stable/manifest.json", 1024).await.unwrap(),
            b"head"
        );
        assert!(matches!(
            source.fetch("stable/manifest.json", 3).await,
            Err(SourceError::TooLarge { limit: 3, .. })
        ));
        assert!(matches!(
            source.fetch("beta/manifest.json", 1024).await,
            Err(SourceError::Missing { location }) if location.ends_with("beta/manifest.json")
        ));
        let dest = dir.path().join("copy");
        let digest = source
            .fetch_to("stable/manifest.json", &dest, 1024)
            .await
            .unwrap();
        assert_eq!(digest, Digest::of(b"head"));
        assert_eq!(std::fs::read(&dest).unwrap(), b"head");
        assert!(matches!(
            source.fetch_to("stable/manifest.json", &dest, 2).await,
            Err(SourceError::TooLarge { limit: 2, .. })
        ));
        assert!(matches!(
            source.fetch_to("stable/none.json", &dest, 2).await,
            Err(SourceError::Missing { .. })
        ));
    }
}
