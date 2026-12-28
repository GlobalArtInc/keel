use std::cmp::Ordering;

#[derive(Clone, Copy, Debug)]
pub(super) struct Counted {
    pub(super) term: i64,
    pub(super) issued: i64,
    pub(super) proven: i64,
    pub(super) replaced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Issue(i64),
    CatchUp(i64),
    RolledBack { term: i64, number: i64 },
    Newer(i64),
    Copied,
}

pub(super) fn decide(counted: Counted, shown: i64, proven_at: Option<i64>) -> Decision {
    let term = match (shown, proven_at) {
        (..=0, _) => counted.term,
        (_, Some(term)) => term,
        (_, None) => return Decision::Copied,
    };
    let is_unknown = shown > counted.issued;
    match term.cmp(&counted.term) {
        Ordering::Greater => Decision::Newer(term),
        Ordering::Equal if is_unknown && counted.replaced => Decision::Newer(term),
        Ordering::Equal if is_unknown => Decision::RolledBack {
            term,
            number: after(shown),
        },
        Ordering::Less if is_unknown => Decision::CatchUp(after(shown)),
        _ if shown < counted.proven => Decision::Copied,
        _ => Decision::Issue(after(counted.issued)),
    }
}

fn after(number: i64) -> i64 {
    number.saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERM: i64 = 100;

    #[test]
    fn a_number_is_believed_only_with_its_proof_and_the_term_tells_what_it_means() {
        let counted = Counted {
            term: TERM,
            issued: 10,
            proven: 8,
            replaced: false,
        };
        let new = Counted {
            issued: 0,
            proven: 0,
            ..counted
        };
        let enrolled_again = Counted {
            proven: 0,
            ..counted
        };
        let replaced = Counted {
            replaced: true,
            ..counted
        };
        let (older, newer) = (Some(TERM - 1), Some(TERM + 1));
        for (counted, shown, proven_at, decision) in [
            (new, 0, None, Decision::Issue(1)),
            (enrolled_again, 0, None, Decision::Issue(11)),
            (counted, 0, None, Decision::Copied),
            (counted, 7, Some(TERM), Decision::Copied),
            (counted, 7, older, Decision::Copied),
            (counted, 8, Some(TERM), Decision::Issue(11)),
            (counted, 9, older, Decision::Issue(11)),
            (counted, 10, Some(TERM), Decision::Issue(11)),
            (enrolled_again, 3, Some(TERM), Decision::Issue(11)),
            (counted, 9, None, Decision::Copied),
            (counted, i64::MAX, None, Decision::Copied),
            (new, 1, None, Decision::Copied),
            (
                counted,
                11,
                Some(TERM),
                Decision::RolledBack {
                    term: TERM,
                    number: 12,
                },
            ),
            (counted, 11, older, Decision::CatchUp(12)),
            (counted, 11, newer, Decision::Newer(TERM + 1)),
            (counted, 7, newer, Decision::Newer(TERM + 1)),
            (replaced, 11, Some(TERM), Decision::Newer(TERM)),
            (replaced, 11, older, Decision::CatchUp(12)),
            (replaced, 10, Some(TERM), Decision::Issue(11)),
        ] {
            assert_eq!(
                decide(counted, shown, proven_at),
                decision,
                "{shown} proven at {proven_at:?} against {counted:?}"
            );
        }
    }
}
