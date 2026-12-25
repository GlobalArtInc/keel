use crate::Error;

const NAME_MAX: usize = 512;
const SEGMENT_MAX: usize = 128;

fn plain(segment: &str) -> bool {
    segment.len() <= SEGMENT_MAX
        && segment != "."
        && !segment.contains("..")
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub(crate) fn admitted(name: &str) -> bool {
    name.len() <= NAME_MAX
        && name
            .split('/')
            .all(|segment| !segment.is_empty() && plain(segment))
}

pub(crate) fn check(name: &str) -> Result<(), Error> {
    if admitted(name) {
        Ok(())
    } else {
        Err(Error::Invalid("name"))
    }
}

pub(crate) fn check_prefix(prefix: &str) -> Result<(), Error> {
    let (folders, start) = match prefix.rsplit_once('/') {
        Some((folders, start)) => (admitted(folders), start),
        None => (true, prefix),
    };
    if folders && prefix.len() <= NAME_MAX && plain(start) {
        Ok(())
    } else {
        Err(Error::Invalid("prefix"))
    }
}

pub(crate) fn check_folder(prefix: &str) -> Result<(), Error> {
    if prefix.is_empty() || prefix.strip_suffix('/').is_some_and(admitted) {
        Ok(())
    } else {
        Err(Error::Invalid("prefix"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_plain_segments_and_never_leads_out_of_its_place() {
        let segment = "s".repeat(128);
        let longest = [segment.as_str(); 4].join("/");
        for name in ["a", "a/b-1/c_2.tar.zst.sealed", ".hidden", &longest[..512]] {
            assert!(admitted(name), "{name}");
        }
        let long = "s".repeat(129);
        let deep = vec!["ab"; 180].join("/");
        for name in [
            "", "/a", "a/", "a//b", ".", "..", "a/../b", "../../x", "a..b", "a b", "a+b", "a%2e",
            "a\\b", "a\0", "\u{43a}", "a~", &long, &deep,
        ] {
            assert_eq!(check(name), Err(Error::Invalid("name")), "{name:?}");
        }
    }

    #[test]
    fn a_list_starts_with_a_folder_or_with_the_first_letters_of_a_name() {
        for prefix in ["", "keel-", "panel/", "panel/17", "a/b/"] {
            assert_eq!(check_prefix(prefix), Ok(()), "{prefix}");
        }
        for prefix in ["/", "../", "a/../", "a//", "a b", "a/..", "."] {
            assert_eq!(
                check_prefix(prefix),
                Err(Error::Invalid("prefix")),
                "{prefix}"
            );
        }
    }

    #[test]
    fn the_folders_are_asked_for_under_the_whole_place_or_under_a_folder() {
        for prefix in ["", "panel/", "a/b/"] {
            assert_eq!(check_folder(prefix), Ok(()), "{prefix}");
        }
        for prefix in ["/", "panel", "../", "a//", "a b/", "a/.."] {
            let refused = Err(Error::Invalid("prefix"));
            assert_eq!(check_folder(prefix), refused, "{prefix}");
        }
    }
}
