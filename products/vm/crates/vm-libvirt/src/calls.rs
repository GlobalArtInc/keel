use std::time::Duration;

use crate::connection::Connection;
use crate::error::Result;
use crate::packet::MAX_STRING;
use crate::procedure::{
    CONNECT_GET_CAPABILITIES, CONNECT_GET_DOMAIN_CAPABILITIES, CONNECT_GET_LIBRARY_VERSION,
    CONNECT_GET_VERSION, CONNECT_LIST_ALL_DOMAINS, DOMAIN_AGENT_COMMAND, DOMAIN_BLOCK_RESIZE,
    DOMAIN_CREATE_WITH_FLAGS, DOMAIN_DEFINE_XML_FLAGS, DOMAIN_DESTROY_FLAGS, DOMAIN_GET_AUTOSTART,
    DOMAIN_GET_DISK_ERRORS, DOMAIN_GET_STATE, DOMAIN_GET_XML, DOMAIN_LOOKUP_BY_UUID, DOMAIN_REBOOT,
    DOMAIN_RESET, DOMAIN_RESUME, DOMAIN_SET_AUTOSTART, DOMAIN_SHUTDOWN_FLAGS,
    DOMAIN_UNDEFINE_FLAGS, Procedure,
};
use crate::types::{
    DestroyFlags, DiskError, Domain, DomainStatus, RebootFlags, ShutdownFlags, StartFlags,
    UndefineFlags, Uuid, Version, XmlFlags,
};
use crate::xdr::{Decoder, XdrError};

const MAX_DOMAINS: usize = 16_384;
const MAX_DISK_ERRORS: u16 = 256;
const MAX_AGENT_REPLY: usize = 1_048_576;
const AGENT_MARGIN: Duration = Duration::from_secs(5);
const AGENT_LEAD: Duration = Duration::from_secs(1);
const DEFINE_VALIDATE: u32 = 1;
const RESIZE_BYTES: u32 = 1;
const RESIZE_EXTEND_ONLY: u32 = 1 << 2;

impl Connection {
    pub fn library_version(&self) -> Result<Version> {
        self.query(CONNECT_GET_LIBRARY_VERSION, |_| Ok(()), |d| d.u64())
            .map(Version::from_number)
    }

    pub fn hypervisor_version(&self) -> Result<Version> {
        self.query(CONNECT_GET_VERSION, |_| Ok(()), |d| d.u64())
            .map(Version::from_number)
    }

    pub fn capabilities(&self) -> Result<String> {
        self.query(
            CONNECT_GET_CAPABILITIES,
            |_| Ok(()),
            |decoder| decoder.string(MAX_STRING),
        )
    }

    pub fn domain_capabilities(
        &self,
        architecture: &str,
        machine: &str,
        virtualization: &str,
    ) -> Result<String> {
        self.query(
            CONNECT_GET_DOMAIN_CAPABILITIES,
            |encoder| {
                encoder.optional_string(None, MAX_STRING)?;
                for value in [architecture, machine, virtualization] {
                    encoder.optional_string(Some(value), MAX_STRING)?;
                }
                encoder.u32(0);
                Ok(())
            },
            |decoder| decoder.string(MAX_STRING),
        )
    }

    pub fn domains(&self) -> Result<Vec<Domain>> {
        self.query(
            CONNECT_LIST_ALL_DOMAINS,
            |encoder| {
                encoder.i32(1).u32(0);
                Ok(())
            },
            |decoder| {
                let domains = decoder.array(MAX_DOMAINS, Domain::decode)?;
                if usize::try_from(decoder.u32()?) != Ok(domains.len()) {
                    return Err(XdrError::Inconsistent);
                }
                Ok(domains)
            },
        )
    }

    pub fn domain(&self, uuid: Uuid) -> Result<Domain> {
        self.query(
            DOMAIN_LOOKUP_BY_UUID,
            |encoder| {
                encoder.fixed(uuid.as_bytes());
                Ok(())
            },
            Domain::decode,
        )
    }

    pub fn status(&self, domain: &Domain) -> Result<DomainStatus> {
        self.on_domain(DOMAIN_GET_STATE, domain, &[0], DomainStatus::decode)
    }

    pub fn disk_errors(&self, domain: &Domain) -> Result<Vec<DiskError>> {
        self.on_domain(
            DOMAIN_GET_DISK_ERRORS,
            domain,
            &[u32::from(MAX_DISK_ERRORS), 0],
            |decoder| {
                let errors = decoder.array(usize::from(MAX_DISK_ERRORS), DiskError::decode)?;
                if usize::try_from(decoder.i32()?) != Ok(errors.len()) {
                    return Err(XdrError::Inconsistent);
                }
                Ok(errors)
            },
        )
    }

    pub fn autostart(&self, domain: &Domain) -> Result<bool> {
        self.on_domain(DOMAIN_GET_AUTOSTART, domain, &[], |d| d.boolean())
    }

    pub fn set_autostart(&self, domain: &Domain, enabled: bool) -> Result<()> {
        self.change(DOMAIN_SET_AUTOSTART, domain, &[u32::from(enabled)])
    }

    pub fn xml(&self, domain: &Domain, flags: XmlFlags) -> Result<String> {
        self.on_domain(DOMAIN_GET_XML, domain, &[flags.bits()], |decoder| {
            decoder.string(MAX_STRING)
        })
    }

    pub fn define(&self, xml: &str) -> Result<Domain> {
        self.query(
            DOMAIN_DEFINE_XML_FLAGS,
            |encoder| {
                encoder.string(xml, MAX_STRING)?.u32(DEFINE_VALIDATE);
                Ok(())
            },
            Domain::decode,
        )
    }

    pub fn undefine(&self, domain: &Domain, flags: UndefineFlags) -> Result<()> {
        self.change(DOMAIN_UNDEFINE_FLAGS, domain, &[flags.bits()])
    }

    pub fn start(&self, domain: &Domain, flags: StartFlags) -> Result<Domain> {
        self.on_domain(
            DOMAIN_CREATE_WITH_FLAGS,
            domain,
            &[flags.bits()],
            Domain::decode,
        )
    }

    pub fn shutdown(&self, domain: &Domain, flags: ShutdownFlags) -> Result<()> {
        self.change(DOMAIN_SHUTDOWN_FLAGS, domain, &[flags.bits()])
    }

    pub fn reboot(&self, domain: &Domain, flags: RebootFlags) -> Result<()> {
        self.change(DOMAIN_REBOOT, domain, &[flags.bits()])
    }

    pub fn destroy(&self, domain: &Domain, flags: DestroyFlags) -> Result<()> {
        self.change(DOMAIN_DESTROY_FLAGS, domain, &[flags.bits()])
    }

    pub fn reset(&self, domain: &Domain) -> Result<()> {
        self.change(DOMAIN_RESET, domain, &[0])
    }

    pub fn resume(&self, domain: &Domain) -> Result<()> {
        self.change(DOMAIN_RESUME, domain, &[])
    }

    pub fn grow_disk(&self, domain: &Domain, target: &str, bytes: u64) -> Result<()> {
        self.query(
            DOMAIN_BLOCK_RESIZE,
            |encoder| {
                domain.encode(encoder)?;
                encoder
                    .string(target, MAX_STRING)?
                    .u64(bytes)
                    .u32(RESIZE_BYTES | RESIZE_EXTEND_ONLY);
                Ok(())
            },
            |_| Ok(()),
        )
    }

    pub fn agent_command(
        &self,
        domain: &Domain,
        command: &str,
        patience: Duration,
    ) -> Result<Option<String>> {
        let longest = patience.saturating_add(AGENT_MARGIN);
        let limit = self.limit().map_or(longest, |own| own.min(longest));
        let left = patience.min(limit.saturating_sub(AGENT_LEAD));
        let seconds = left.as_secs().max(1);
        self.within(limit).query(
            DOMAIN_AGENT_COMMAND,
            |encoder| {
                domain.encode(encoder)?;
                encoder
                    .string(command, MAX_STRING)?
                    .i32(i32::try_from(seconds).unwrap_or(i32::MAX))
                    .u32(0);
                Ok(())
            },
            |decoder| decoder.optional(|d| d.string(MAX_AGENT_REPLY)),
        )
    }

    fn change(&self, procedure: Procedure, domain: &Domain, words: &[u32]) -> Result<()> {
        self.on_domain(procedure, domain, words, |_| Ok(()))
    }

    fn on_domain<T>(
        &self,
        procedure: Procedure,
        domain: &Domain,
        words: &[u32],
        decode: impl FnOnce(&mut Decoder<'_>) -> std::result::Result<T, XdrError>,
    ) -> Result<T> {
        self.query(
            procedure,
            |encoder| {
                domain.encode(encoder)?;
                for word in words {
                    encoder.u32(*word);
                }
                Ok(())
            },
            decode,
        )
    }
}
