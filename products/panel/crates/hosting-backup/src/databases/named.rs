use std::collections::BTreeSet;
use std::iter;

use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;

const BASE_MAX: usize = 36;
const SYSTEM: &str = "pg_";
const PREFIX: &str = "db_";
const OWNER: &str = "_owner";
const LAST: u32 = 99;

#[derive(Default)]
pub(super) struct Taken {
    pub(super) databases: BTreeSet<String>,
    pub(super) roles: BTreeSet<String>,
}

impl Taken {
    fn has(&self, name: &str) -> bool {
        self.databases.contains(name) || self.roles.contains(&format!("{name}{OWNER}"))
    }
}

pub(super) fn stem(database: &str, created_at: DateTime<Utc>, tz: Tz) -> String {
    let mut base: String = database
        .chars()
        .map(|letter| match letter.to_ascii_lowercase() {
            plain @ ('a'..='z' | '0'..='9' | '_' | '-') => plain,
            _ => '_',
        })
        .collect();
    let begins_with_a_letter = base.starts_with(|first: char| first.is_ascii_lowercase());
    if !begins_with_a_letter || base.starts_with(SYSTEM) {
        base.insert_str(0, PREFIX);
    }
    base.truncate(BASE_MAX);
    let day = created_at.with_timezone(&tz).format("%Y%m%d");
    format!("{base}_restored_{day}")
}

pub(super) fn free(stem: &str, taken: &Taken) -> Option<String> {
    iter::once(stem.to_owned())
        .chain((2..=LAST).map(|number| format!("{stem}_{number}")))
        .find(|name| !taken.has(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATABASE_MAX: usize = 57;

    #[test]
    fn a_name_is_made_of_the_letters_a_new_database_may_have_and_of_the_day_of_the_copy() {
        let at = "2026-12-26T22:30:00Z".parse().expect("an instant");
        let long = "a".repeat(63);
        let cut = "a".repeat(BASE_MAX);
        for (database, base) in [
            ("shop", "shop"),
            ("Shop-One", "shop-one"),
            ("pg_shop", "db_pg_shop"),
            ("PG_shop", "db_pg_shop"),
            ("1c", "db_1c"),
            ("_shop", "db__shop"),
            ("", "db_"),
            ("лавка", "db______"),
            ("a\"b;c", "a_b_c"),
            (long.as_str(), cut.as_str()),
        ] {
            let name = stem(database, at, Tz::Europe__Budapest);
            assert_eq!(name, format!("{base}_restored_20261226"), "{database}");
            assert!(format!("{name}_{LAST}").len() <= DATABASE_MAX, "{name}");
        }
        let later = stem("shop", at, Tz::Asia__Tokyo);
        assert_eq!(later, "shop_restored_20261227");
    }

    #[test]
    fn a_name_of_a_database_or_of_its_owner_is_passed_over_until_none_is_left() {
        let mut taken = Taken::default();
        assert_eq!(free("shop", &taken).as_deref(), Some("shop"));
        taken.databases.insert("shop".to_owned());
        assert_eq!(free("shop", &taken).as_deref(), Some("shop_2"));
        taken
            .roles
            .extend(["shop_2_owner", "shop_3"].map(str::to_owned));
        assert_eq!(free("shop", &taken).as_deref(), Some("shop_3"));
        taken
            .databases
            .extend((3..LAST).map(|number| format!("shop_{number}")));
        assert_eq!(free("shop", &taken).as_deref(), Some("shop_99"));
        taken.databases.insert("shop_99".to_owned());
        assert_eq!(free("shop", &taken), None);
    }
}
