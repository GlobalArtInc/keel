use serde::Serialize;

const DEFAULT_REGISTRY: &str = "docker.io";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Image {
    pub given: String,
    pub registry: String,
    pub repository: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
}

impl Image {
    #[must_use]
    pub fn parse(given: &str) -> Option<Self> {
        if given.is_empty() || given.len() > 255 {
            return None;
        }
        let (rest, digest) = match given.split_once('@') {
            Some((rest, digest)) => (rest, Some(digest)),
            None => (given, None),
        };
        if digest.is_some_and(|digest| !is_digest(digest)) {
            return None;
        }
        let (path, tag) = match rest.rsplit_once(':') {
            Some((path, tag)) if !tag.contains('/') => (path, Some(tag)),
            _ => (rest, None),
        };
        if tag.is_some_and(|tag| !is_tag(tag)) {
            return None;
        }
        let (registry, repository) = match path.split_once('/') {
            Some((first, rest)) if first.contains(['.', ':']) || first == "localhost" => {
                (first, rest.to_owned())
            }
            Some(_) => (DEFAULT_REGISTRY, path.to_owned()),
            None => (DEFAULT_REGISTRY, format!("library/{path}")),
        };
        let registry = if registry == "index.docker.io" {
            DEFAULT_REGISTRY
        } else {
            registry
        };
        let repository = if registry == DEFAULT_REGISTRY && !repository.contains('/') {
            format!("library/{repository}")
        } else {
            repository
        };
        if !is_registry(registry) || !repository.split('/').all(is_component) {
            return None;
        }
        Some(Self {
            given: given.to_owned(),
            registry: registry.to_owned(),
            repository,
            tag: match (tag, digest) {
                (None, None) => Some("latest".to_owned()),
                _ => tag.map(str::to_owned),
            },
            digest: digest.map(str::to_owned),
        })
    }

    #[must_use]
    pub fn same_as(&self, other: &Self) -> bool {
        self.registry == other.registry
            && self.repository == other.repository
            && self.tag == other.tag
            && self.digest == other.digest
    }

    pub(crate) fn unknown() -> Self {
        Self {
            given: String::new(),
            registry: String::new(),
            repository: String::new(),
            tag: None,
            digest: None,
        }
    }
}

fn is_digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn is_tag(text: &str) -> bool {
    text.len() <= 128
        && text.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_registry(text: &str) -> bool {
    let (host, port) = match text.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (text, None),
    };
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || matches!(c, '.' | '-'))
        && port.is_none_or(|port| {
            port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port > 0)
        })
}

fn is_component(text: &str) -> bool {
    let word = |c: char| c.is_ascii_digit() || c.is_ascii_lowercase();
    text.starts_with(word)
        && text.ends_with(word)
        && text
            .chars()
            .all(|c| word(c) || matches!(c, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_become_full() {
        let full = |text: &str| {
            let image = Image::parse(text)?;
            Some((image.registry, image.repository, image.tag))
        };
        let expect = |registry: &str, repository: &str, tag: &str| {
            Some((registry.into(), repository.into(), Some(tag.into())))
        };
        assert_eq!(
            full("nginx"),
            expect("docker.io", "library/nginx", "latest")
        );
        assert_eq!(
            full("docker.io/nginx:1"),
            expect("docker.io", "library/nginx", "1")
        );
        assert_eq!(
            full("localhost:5000/a/b:v1"),
            expect("localhost:5000", "a/b", "v1")
        );
        for text in [
            "",
            ":1",
            "nginx:",
            "Nginx",
            "a//b",
            "a b",
            "a:1\n",
            "nginx@sha256:12",
            "a/../b",
            "x:99999/a",
            "http://a/b",
        ] {
            assert_eq!(full(text), None, "{text}");
        }
    }
}
