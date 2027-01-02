use keel::prelude::*;

pub use crate::value::{RecordType, VALUE_MAX};

pub fn check(
    kind: RecordType,
    name: &str,
    value: &str,
    priority: Option<u16>,
    weight: Option<u16>,
    port: Option<u16>,
) -> Result<()> {
    crate::value::Entry::checked(kind, name, value, priority, weight, port).map(drop)
}

pub fn alone<'a>(
    kind: RecordType,
    name: &str,
    beside: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    crate::value::alone(kind, name, beside)
}
