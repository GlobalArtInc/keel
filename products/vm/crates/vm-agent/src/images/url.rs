pub const SCHEME: &str = "https://";
pub(crate) const PORT: &str = ":443";
const URL_LIMIT: usize = 4096;
const HOST_LIMIT: usize = 253;
const LABEL_LIMIT: usize = 63;

pub fn host(url: &str) -> Option<&str> {
    let (authority, _) = url.strip_prefix(SCHEME)?.split_once('/')?;
    let host = authority.strip_suffix(PORT).unwrap_or(authority);
    (url.len() <= URL_LIMIT && url.bytes().all(in_a_url) && is_a_name(host)).then_some(host)
}

fn in_a_url(byte: u8) -> bool {
    byte.is_ascii_graphic() && !b"\"#<>\\^`{|}".contains(&byte)
}

fn is_a_name(host: &str) -> bool {
    let label = |label: &str| {
        (1..=LABEL_LIMIT).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    let last = host.rsplit('.').next().unwrap_or_default();
    host.len() <= HOST_LIMIT
        && host.split('.').all(label)
        && last.starts_with(|first: char| first.is_ascii_alphabetic())
}
