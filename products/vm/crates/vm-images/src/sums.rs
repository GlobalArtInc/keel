use std::collections::BTreeSet;

use ipnet::IpNet;

use crate::api::Outside;
use crate::catalog::{Algorithm, Entry};
use crate::outside::{Astray, Place, place_of};

pub(crate) const SUMS: &str = "vm.image.error.sums";
const LIMIT: usize = 1 << 20;

pub(crate) async fn latest(
    outside: &dyn Outside,
    networks: &[IpNet],
    entry: &Entry,
    image: &str,
) -> Result<String, Astray> {
    let Place { url, addresses } = place_of(outside, networks, &entry.sums.url).await?;
    let list = outside
        .read(url.expose(), &addresses, LIMIT)
        .await
        .map_err(|error| Astray::of(&error))?;
    sum_of(&list, image, entry.sums.algorithm).map_err(|why| Astray {
        key: SUMS,
        detail: why.to_owned(),
        passes: false,
    })
}

fn sum_of(list: &str, image: &str, algorithm: Algorithm) -> Result<String, &'static str> {
    let name = image.rsplit('/').next().unwrap_or(image);
    let sums: BTreeSet<String> = list
        .lines()
        .filter_map(|line| named(line, algorithm))
        .filter(|(named, sum)| *named == name && fits(sum, algorithm))
        .map(|(_, sum)| sum.to_ascii_lowercase())
        .collect();
    let mut sums = sums.into_iter();
    match (sums.next(), sums.next()) {
        (Some(sum), None) => Ok(sum),
        (Some(_), Some(_)) => Err("the list has different sums of the file"),
        (None, _) => Err("the list has no sum of the file"),
    }
}

fn named(line: &str, algorithm: Algorithm) -> Option<(&str, &str)> {
    let labelled = line
        .strip_prefix(algorithm.label())
        .and_then(|rest| rest.strip_prefix(" ("));
    if let Some(rest) = labelled {
        return rest.rsplit_once(") = ");
    }
    let (sum, rest) = line.split_once(' ')?;
    let name = rest.strip_prefix([' ', '*'])?;
    Some((name, sum))
}

fn fits(sum: &str, algorithm: Algorithm) -> bool {
    sum.len() == algorithm.digits() && sum.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: &str = "https://images.example.org/latest/base.x86_64.qcow2";

    fn found(list: &str, algorithm: Algorithm) -> Result<String, &'static str> {
        sum_of(list, IMAGE, algorithm)
    }

    #[test]
    fn a_sum_is_found_in_every_format_the_distributions_publish() {
        let (short, long) = ("ab".repeat(32), "cd".repeat(64));
        for (list, algorithm, sum) in [
            (
                format!("{long}  other.qcow2\n{long}  base.x86_64.qcow2\n"),
                Algorithm::Sha512,
                &long,
            ),
            (
                format!("{} *base.x86_64.qcow2\r\n", short.to_uppercase()),
                Algorithm::Sha256,
                &short,
            ),
            (
                format!("# base.x86_64.qcow2: 1 bytes\nSHA256 (base.x86_64.qcow2) = {short}\n"),
                Algorithm::Sha256,
                &short,
            ),
        ] {
            assert_eq!(found(&list, algorithm).as_ref(), Ok(sum), "{list}");
        }
    }

    #[test]
    fn a_list_without_the_very_name_a_sum_of_the_length_or_one_answer_is_refused() {
        let (sum, other) = ("ab".repeat(32), "cd".repeat(32));
        let none = Err("the list has no sum of the file");
        for list in [
            String::new(),
            format!("{sum}  Base.x86_64.qcow2\n{sum}  old/base.x86_64.qcow2\n"),
            format!("{sum}  base.x86_64.qcow2.asc\n"),
            format!("{sum}cd  base.x86_64.qcow2\n"),
            format!("{}zz  base.x86_64.qcow2\n", &sum[2..]),
            format!("SHA512 (base.x86_64.qcow2) = {sum}\n"),
        ] {
            assert_eq!(found(&list, Algorithm::Sha256), none, "{list}");
        }
        let twice = format!("{sum}  base.x86_64.qcow2\n{sum} *base.x86_64.qcow2\n");
        assert_eq!(found(&twice, Algorithm::Sha256), Ok(sum));
        let split = format!("{twice}{other}  base.x86_64.qcow2\n");
        let many = Err("the list has different sums of the file");
        assert_eq!(found(&split, Algorithm::Sha256), many);
    }
}
