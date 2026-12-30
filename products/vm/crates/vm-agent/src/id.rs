use std::fmt;

use keel::types::Id;
use ulid::Ulid;

const DASHES: [usize; 4] = [8, 13, 18, 23];
const LENGTH: usize = 36;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MachineId(Id);

impl MachineId {
    pub fn id(&self) -> Id {
        self.0
    }

    pub fn uuid(&self) -> String {
        let mut text = format!("{:032x}", u128::from(Ulid::from(self.0)));
        for at in DASHES {
            text.insert(at, '-');
        }
        text
    }

    pub fn from_uuid(text: &str) -> Option<Self> {
        if text.len() != LENGTH {
            return None;
        }
        let mut number = 0_u128;
        for (at, character) in text.char_indices() {
            if DASHES.contains(&at) {
                if character != '-' {
                    return None;
                }
            } else {
                number = number << 4 | u128::from(character.to_digit(16)?);
            }
        }
        Some(Self(Id::from(Ulid::from(number))))
    }
}

pub fn job_id(op: Id, step: &str) -> String {
    format!("{op}-{step}").to_ascii_lowercase()
}

impl From<Id> for MachineId {
    fn from(id: Id) -> Self {
        Self(id)
    }
}

impl fmt::Debug for MachineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MachineId({})", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(text: &str) -> MachineId {
        MachineId::from(text.parse::<Id>().expect("an identifier"))
    }

    #[test]
    fn an_identifier_and_a_uuid_are_two_spellings_of_one_number() {
        for (id, uuid) in [
            (
                "01ARZ3NDEKTSV4RRFFQ69G5FAV",
                "01563e3a-b5d3-d676-4c61-efb99302bd5b",
            ),
            (
                "7MFB0GPP6C8DSAASRE0ASC7N3S",
                "f47ac10b-58cc-4372-a567-0e02b2c3d479",
            ),
            (
                "00000000000000000000000000",
                "00000000-0000-0000-0000-000000000000",
            ),
            (
                "7ZZZZZZZZZZZZZZZZZZZZZZZZZ",
                "ffffffff-ffff-ffff-ffff-ffffffffffff",
            ),
        ] {
            assert_eq!(machine(id).uuid(), uuid);
            assert_eq!(MachineId::from_uuid(uuid), Some(machine(id)));
            assert_eq!(
                MachineId::from_uuid(&uuid.to_uppercase()),
                Some(machine(id))
            );
        }
    }

    #[test]
    fn a_job_is_named_after_the_operation_and_its_step_in_lowercase() {
        let op = machine("01ARZ3NDEKTSV4RRFFQ69G5FAV").id();
        assert_eq!(
            job_id(op, "download"),
            "01arz3ndektsv4rrffq69g5fav-download"
        );
    }

    #[test]
    fn a_uuid_is_read_in_its_dashed_form_alone() {
        for refused in [
            "",
            "f47ac10b58cc4372a5670e02b2c3d479",
            "{f47ac10b-58cc-4372-a567-0e02b2c3d479}",
            "f47ac10b-58cc-4372-a567-0e02b2c3d47",
            "f47ac10b-58cc-4372-a567-0e02b2c3d47g",
            "f47ac10b-58cc-4372-a567-0e02b2c3d4-9",
            "f47ac10b058cc-4372-a567-0e02b2c3d479",
            "f47ac10b-58cc-4372-a567-0e02b2c3d4é",
        ] {
            assert_eq!(MachineId::from_uuid(refused), None, "{refused}");
        }
    }
}
