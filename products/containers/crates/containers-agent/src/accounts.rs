use std::path::{Path, PathBuf};

use keel_containers_rules::policy::Span;

use crate::dir::Dir;
use crate::error::Error;

const LIMIT: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Table {
    Users,
    Groups,
    LentUsers,
    LentGroups,
}

const TABLES: [(&str, Table); 4] = [
    ("passwd", Table::Users),
    ("group", Table::Groups),
    ("subuid", Table::LentUsers),
    ("subgid", Table::LentGroups),
];

#[derive(Clone, Debug)]
pub(crate) struct Claim {
    pub(crate) span: Span,
    name: String,
    path: PathBuf,
    table: Table,
}

#[derive(Debug)]
pub(crate) struct Accounts(Vec<Claim>);

impl Accounts {
    pub(crate) fn read(etc: &Path) -> Result<Self, Error> {
        let dir = Dir::open(etc, etc, 0)?;
        let mut claims = Vec::new();
        for (file, table) in TABLES {
            let path = dir.path_of(file)?;
            let Some(bytes) = dir.read_of_any_owner(file, LIMIT)? else {
                if table.is_lent() {
                    continue;
                }
                return Err(Error::Missing { path });
            };
            for (place, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
                if line.trim().is_empty() || line.starts_with(['#', '+', '-']) {
                    continue;
                }
                let spans = table.spans(line).ok_or_else(|| Error::Accounts {
                    path: path.clone(),
                    line: place + 1,
                })?;
                let name = line.split(':').next().unwrap_or_default();
                claims.extend(spans.into_iter().map(|span| Claim {
                    span,
                    name: name.to_owned(),
                    path: path.clone(),
                    table,
                }));
            }
        }
        Ok(Self(claims))
    }

    pub(crate) fn claim(&self, span: Span) -> Option<&Claim> {
        self.0.iter().find(|claim| overlap(claim.span, span))
    }

    pub(crate) fn lent_from(&self, uid: u32, gid: u32) -> Option<[Span; 2]> {
        let from = |table, first| {
            self.lent()
                .find(|claim| claim.table == table && claim.span.from() == first)
                .map(|claim| claim.span)
        };
        Some([from(Table::LentUsers, uid)?, from(Table::LentGroups, gid)?])
    }

    pub(crate) fn lent_to(&self, name: &str) -> impl Iterator<Item = Span> {
        self.lent()
            .filter(move |claim| claim.name == name)
            .map(|claim| claim.span)
    }

    fn lent(&self) -> impl Iterator<Item = &Claim> {
        self.0.iter().filter(|claim| {
            let is_same = |other: &Claim| other.table.is_lent() && other.name == claim.name;
            claim.table.is_lent()
                && self
                    .0
                    .iter()
                    .all(|other| is_same(other) || !overlap(other.span, claim.span))
        })
    }
}

impl Claim {
    pub(crate) fn overlap(&self) -> Error {
        Error::Overlap {
            with: format!("{} in {}", self.name, self.path.display()),
            from: self.span.from(),
            to: self.span.to(),
        }
    }
}

impl Table {
    fn is_lent(self) -> bool {
        matches!(self, Self::LentUsers | Self::LentGroups)
    }

    fn spans(self, line: &str) -> Option<Vec<Span>> {
        let fields: Vec<&str> = line.split(':').collect();
        let number = |place: usize| fields.get(place)?.parse::<u32>().ok();
        match self {
            Self::Users => Some(vec![
                Span::counted(number(2)?, 1)?,
                Span::counted(number(3)?, 1)?,
            ]),
            Self::Groups => Some(vec![Span::counted(number(2)?, 1)?]),
            Self::LentUsers | Self::LentGroups => {
                let (from, count) = (number(1)?, number(2)?);
                let Some(more) = count.checked_sub(1) else {
                    return Some(Vec::new());
                };
                Some(vec![Span::new(from, from.saturating_add(more))?])
            }
        }
    }
}

fn overlap(one: Span, other: Span) -> bool {
    one.from() <= other.to() && other.from() <= one.to()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_lent_range_is_separate_only_when_no_account_has_a_number_in_it() {
        let etc = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| fs::write(etc.path().join(file), text).unwrap();
        write(
            "passwd",
            "root:x:0:0::/:/bin/sh\nguest:x:300005:300005::/:/bin/sh\n",
        );
        write("group", "root:x:0:\n");
        let lent = "dockremap:100000:65536\ncontainers:200000:65536\nother:300000:65536\n";
        write("subuid", lent);
        write("subgid", lent);
        let accounts = Accounts::read(etc.path()).unwrap();
        let span = |from| Span::counted(from, 65536).unwrap();
        assert_eq!(
            accounts.lent_from(100_000, 100_000),
            Some([span(100_000); 2])
        );
        assert_eq!(accounts.lent_from(300_000, 300_000), None);
        assert_eq!(accounts.lent_from(100_001, 100_000), None);
        let lent: Vec<Span> = accounts.lent_to("containers").collect();
        assert_eq!(lent, [span(200_000); 2]);
        assert!(accounts.claim(span(400_000)).is_none());
        let inside = Span::counted(250_000, 1).unwrap();
        assert_eq!(accounts.claim(inside).unwrap().span, span(200_000));
    }
}
