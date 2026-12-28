use std::io::{self, ErrorKind};

use serde::{Deserialize, Serialize};

const ROOT_UID: u32 = 0;
const TOO_MANY_LINKS: i32 = if cfg!(target_os = "linux") { 40 } else { 62 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Looker {
    Panel,
    Account,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Own,
    Foreign,
    Unseen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    pub path: String,
    pub target: Target,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "way", rename_all = "lowercase")]
pub enum Way {
    Open,
    Refused(Refused),
    Hidden,
}

impl Way {
    pub fn find(
        looker: Looker,
        home: &str,
        root: &str,
        link: impl Fn(&str) -> io::Result<Option<u32>>,
        target: impl Fn(&str) -> io::Result<u32>,
    ) -> io::Result<Self> {
        known(walk(looker, home, root, link, target))
    }

    pub fn is_within(&self, root: &str) -> bool {
        match self {
            Self::Open | Self::Hidden => true,
            Self::Refused(refused) => root
                .strip_prefix(refused.path.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
        }
    }
}

fn known(walked: io::Result<Option<Refused>>) -> io::Result<Way> {
    match walked {
        Ok(None) => Ok(Way::Open),
        Ok(Some(refused)) => Ok(Way::Refused(refused)),
        Err(error) if leads_nowhere(&error) => Ok(Way::Open),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Ok(Way::Hidden),
        Err(error) => Err(error),
    }
}

fn leads_nowhere(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
    ) || error.raw_os_error() == Some(TOO_MANY_LINKS)
}

fn walk(
    looker: Looker,
    home: &str,
    root: &str,
    link: impl Fn(&str) -> io::Result<Option<u32>>,
    target: impl Fn(&str) -> io::Result<u32>,
) -> io::Result<Option<Refused>> {
    let user = target(home)?;
    let mut path = home.to_owned();
    for level in root.split('/') {
        path.push('/');
        path.push_str(level);
        let Some(owner) = link(&path)? else {
            continue;
        };
        if let Some(target) = judge(looker, user, owner, target(&path))? {
            let path = path[home.len() + 1..].to_owned();
            return Ok(Some(Refused { path, target }));
        }
    }
    Ok(None)
}

fn judge(
    looker: Looker,
    user: u32,
    link: u32,
    target: io::Result<u32>,
) -> io::Result<Option<Target>> {
    match target {
        Ok(target) if target == link => Ok(None),
        Ok(target) if target == user && target != ROOT_UID => Ok(Some(Target::Own)),
        Ok(_) => Ok(Some(Target::Foreign)),
        Err(error)
            if error.kind() == ErrorKind::PermissionDenied
                && (link != user || looker == Looker::Account) =>
        {
            Ok(Some(Target::Unseen))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_of_another_owner_is_refused_and_named_by_what_is_known_of_its_target() {
        for (user, link, target, judged) in [
            (1001, 1001, 1001, None),
            (1001, 0, 0, None),
            (1001, 0, 1001, Some(Target::Own)),
            (1001, 1001, 1002, Some(Target::Foreign)),
            (1001, 1001, 0, Some(Target::Foreign)),
            (0, 1001, 0, Some(Target::Foreign)),
        ] {
            for looker in [Looker::Panel, Looker::Account] {
                let found = judge(looker, user, link, Ok(target)).unwrap();
                assert_eq!(found, judged, "{looker:?}");
            }
        }
        let hidden = || Err(ErrorKind::PermissionDenied.into());
        for (looker, link) in [
            (Looker::Panel, 0),
            (Looker::Account, 0),
            (Looker::Account, 1001),
        ] {
            let found = judge(looker, 1001, link, hidden()).unwrap();
            assert_eq!(found, Some(Target::Unseen), "{looker:?} {link}");
            let gone = Err(ErrorKind::NotFound.into());
            assert!(judge(looker, 1001, link, gone).is_err());
        }
        assert!(judge(Looker::Panel, 1001, 1001, hidden()).is_err());
    }

    #[test]
    fn only_a_refusal_hides_a_path_and_any_other_failure_is_an_error() {
        let hidden = known(Err(ErrorKind::PermissionDenied.into()));
        assert_eq!(hidden.unwrap(), Way::Hidden);
        let failed = known(Err(io::Error::other("the disk went away")));
        assert!(failed.is_err());
    }

    #[test]
    fn the_first_refused_level_is_named_below_the_home() {
        let link = |path: &str| Ok(path.ends_with("/link").then_some(1001));
        let target = |path: &str| Ok(if path.ends_with("/link") { 0 } else { 1001 });
        let way = Way::find(Looker::Panel, "/home/a", "own/link/share", link, target).unwrap();
        let refused = Refused {
            path: "own/link".to_owned(),
            target: Target::Foreign,
        };
        assert_eq!(way, Way::Refused(refused));
        assert!(way.is_within("own/link/share") && way.is_within("own/link"));
        for root in ["own", "own/linked", "/home/a/own/link"] {
            assert!(!way.is_within(root), "{root}");
        }
    }
}
