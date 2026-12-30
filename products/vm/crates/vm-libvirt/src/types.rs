use std::fmt;

use crate::packet::MAX_STRING;
use crate::xdr::{Decoder, Encoder, XdrError};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Uuid([u8; 16]);

impl Uuid {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().enumerate() {
            if matches!(index, 4 | 6 | 8 | 10) {
                formatter.write_str("-")?;
            }
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    pub name: String,
    pub uuid: Uuid,
    pub id: Option<i32>,
}

impl Domain {
    pub(crate) fn decode(decoder: &mut Decoder<'_>) -> Result<Self, XdrError> {
        let name = decoder.string(MAX_STRING)?;
        let uuid = Uuid(decoder.fixed()?);
        let id = decoder.i32()?;
        Ok(Self {
            name,
            uuid,
            id: (id >= 0).then_some(id),
        })
    }

    pub(crate) fn encode(&self, encoder: &mut Encoder) -> Result<(), XdrError> {
        encoder
            .string(&self.name, MAX_STRING)?
            .fixed(&self.uuid.0)
            .i32(self.id.unwrap_or(-1));
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub release: u64,
}

impl Version {
    pub(crate) fn from_number(number: u64) -> Self {
        Self {
            major: number / 1_000_000,
            minor: number / 1_000 % 1_000,
            release: number % 1_000,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.release)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomainState(pub i32);

impl DomainState {
    pub const RUNNING: Self = Self(1);
    pub const BLOCKED: Self = Self(2);
    pub const PAUSED: Self = Self(3);
    pub const SHUTTING_DOWN: Self = Self(4);
    pub const OFF: Self = Self(5);
    pub const CRASHED: Self = Self(6);
    pub const PM_SUSPENDED: Self = Self(7);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomainStatus {
    pub state: DomainState,
    pub reason: i32,
}

impl DomainStatus {
    pub const PAUSED_BY_REQUEST: Self = Self::new(DomainState::PAUSED, 1);
    pub const PAUSED_BY_DISK_ERROR: Self = Self::new(DomainState::PAUSED, 5);
    pub const OFF_BY_GUEST: Self = Self::new(DomainState::OFF, 1);
    pub const OFF_BY_HOST: Self = Self::new(DomainState::OFF, 2);
    pub const OFF_AFTER_CRASH: Self = Self::new(DomainState::OFF, 3);
    pub const OFF_AFTER_FAILED_START: Self = Self::new(DomainState::OFF, 6);

    const fn new(state: DomainState, reason: i32) -> Self {
        Self { state, reason }
    }

    pub(crate) fn decode(decoder: &mut Decoder<'_>) -> Result<Self, XdrError> {
        Ok(Self {
            state: DomainState(decoder.i32()?),
            reason: decoder.i32()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskErrorCode(pub i32);

impl DiskErrorCode {
    pub const UNSPECIFIED: Self = Self(1);
    pub const NO_SPACE: Self = Self(2);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskError {
    pub target: String,
    pub code: DiskErrorCode,
}

impl DiskError {
    pub(crate) fn decode(decoder: &mut Decoder<'_>) -> Result<Self, XdrError> {
        Ok(Self {
            target: decoder.string(MAX_STRING)?,
            code: DiskErrorCode(decoder.i32()?),
        })
    }
}

macro_rules! flags {
    ($name:ident { $($flag:ident = $bit:expr),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
        pub struct $name(u32);

        impl $name {
            pub const NONE: Self = Self(0);
            $(pub const $flag: Self = Self(1 << $bit);)+

            pub const fn bits(self) -> u32 {
                self.0
            }
        }

        impl std::ops::BitOr for $name {
            type Output = Self;

            fn bitor(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }
        }
    };
}

flags!(StartFlags { PAUSED = 0 });
flags!(ShutdownFlags {
    ACPI_POWER_BUTTON = 0,
    GUEST_AGENT = 1,
});
flags!(RebootFlags {
    ACPI_POWER_BUTTON = 0,
    GUEST_AGENT = 1,
});
flags!(DestroyFlags {
    GRACEFUL = 0,
    REMOVE_LOGS = 1,
});
flags!(UndefineFlags {
    MANAGED_SAVE = 0,
    SNAPSHOTS_METADATA = 1,
    NVRAM = 2,
    KEEP_NVRAM = 3,
    CHECKPOINTS_METADATA = 4,
    TPM = 5,
});
flags!(XmlFlags { INACTIVE = 1 });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uuid_is_written_the_way_the_daemon_writes_it() {
        let number = 0x0193_f2a0_5b1c_7def_8123_4567_89ab_cdef_u128;
        assert_eq!(
            Uuid::from_bytes(number.to_be_bytes()).to_string(),
            "0193f2a0-5b1c-7def-8123-456789abcdef"
        );
    }

    #[test]
    fn versions_are_read_from_one_number_and_compared() {
        let version = Version::from_number(12_009_003);
        assert_eq!(version.to_string(), "12.9.3");
        assert!(version > Version::from_number(12_007_000));
        assert!(version > Version::from_number(11_010_999));
    }
}
