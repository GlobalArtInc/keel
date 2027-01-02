use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLarge {
    pub size: u64,
    pub limit: u64,
}

const HEAD: &str = "the file takes ";
const BETWEEN: &str = " bytes, and ";
const TAIL: &str = " can be copied now";

impl fmt::Display for TooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { size, limit } = self;
        write!(f, "{HEAD}{size}{BETWEEN}{limit}{TAIL}")
    }
}

impl std::error::Error for TooLarge {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotTold;

impl FromStr for TooLarge {
    type Err = NotTold;

    fn from_str(text: &str) -> Result<Self, NotTold> {
        let (size, limit) = text
            .strip_prefix(HEAD)
            .and_then(|text| text.strip_suffix(TAIL))
            .and_then(|text| text.split_once(BETWEEN))
            .ok_or(NotTold)?;
        let number = |text: &str| text.parse().map_err(|_| NotTold);
        Ok(Self {
            size: number(size)?,
            limit: number(limit)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sizes_of_a_refused_copy_are_read_back_from_the_words_they_are_told_in() {
        let told = TooLarge {
            size: u64::MAX,
            limit: 0,
        };
        assert_eq!(told.to_string().parse(), Ok(told));
        for other in [
            "",
            "the file takes 5 bytes, and -1 can be copied now",
            "the dump needs 5 bytes in /var/lib, and 1 are free",
        ] {
            assert_eq!(other.parse::<TooLarge>(), Err(NotTold), "{other}");
        }
    }
}
