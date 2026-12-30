#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("{file} cannot be read: {reason}")]
    Unreadable { file: &'static str, reason: String },
    #[error("app.yaml names the application {found:?} in the directory {expected:?}")]
    Id { expected: String, found: String },
    #[error("the file {name} the description declares is not shipped")]
    MissingFile { name: String },
    #[error("the field {name} is declared twice")]
    FieldTwice { name: String },
    #[error("the login field {name} has a default")]
    LoginDefault { name: String },
    #[error("the variable {name} is not described correctly")]
    Variable { name: String },
    #[error("{file}: {refusal}")]
    Refused { file: &'static str, refusal: String },
    #[error("{file}: the image of {service} is not pinned by a tag and a digest")]
    Image { file: &'static str, service: String },
    #[error("{file}: {service} has no mem_limit")]
    NoMemoryLimit { file: &'static str, service: String },
    #[error("compose.yaml asks for {total} MiB of memory and memory.least is {least}")]
    Memory { total: u64, least: u64 },
    #[error("compose.yaml has no service {service} to publish")]
    NoPublishedService { service: String },
    #[error("the published service {service} has no healthcheck")]
    NoHealthcheck { service: String },
    #[error(
        "{file}: the ports of {service} are not the one port of the published service on 127.0.0.1"
    )]
    Port { file: &'static str, service: String },
    #[error("{name} differs between setup.yaml and compose.yaml")]
    Differs { name: String },
    #[error("{file}: a secret of {service} stands outside environment")]
    SecretOutsideEnvironment { file: &'static str, service: String },
    #[error("compose.yaml uses {name}, a variable of the first phase")]
    SetupVariable { name: String },
    #[error("{file} uses {name}, which app.yaml does not declare")]
    Undeclared { file: &'static str, name: String },
    #[error("the variable {name} is declared and never used")]
    Unused { name: String },
    #[error("{file}: {name} has a name of its own, so two installations would share it")]
    OwnName { file: &'static str, name: String },
    #[error("{file}: {service} mounts a folder")]
    Folder { file: &'static str, service: String },
    #[error("{file}: {service} adds capabilities")]
    Capabilities { file: &'static str, service: String },
    #[error("the volume {name} is in neither copy.volumes nor copy.skip")]
    UncopiedVolume { name: String },
    #[error("copy names the volume {name}, which compose.yaml does not have")]
    UnknownVolume { name: String },
    #[error("copy.skip leaves {name} out without a reason")]
    NoReason { name: String },
    #[error("the revision must be above zero")]
    RevisionZero,
    #[error("revision {revision} is not recorded, revisions.txt wants the line \"{line}\"")]
    Unrecorded { revision: u32, line: String },
    #[error("the texts have changed under revision {revision}, raise it and record \"{line}\"")]
    Changed { revision: u32, line: String },
}
