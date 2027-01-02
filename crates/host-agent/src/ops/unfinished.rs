use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use nix::unistd::geteuid;

use super::exec::{CAPTURE_MODE, captured};
use super::{Context, valid_file_name};

const ROOTS: [&str; 2] = ["dumps", "transfer"];

pub(crate) fn clear(context: &Context) {
    for root in ROOTS.iter().filter_map(|root| context.policy.root(root)) {
        if let Err(error) = cleared(context, root) {
            tracing::warn!(
                root = %root.display(),
                error = %error,
                "copies an agent left unfinished may still be there"
            );
        }
    }
}

fn cleared(context: &Context, root: &Path) -> io::Result<()> {
    let root = match root.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        root => root?,
    };
    let entries = fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?;
    for entry in entries {
        let path = entry.path();
        let named = entry
            .file_name()
            .to_str()
            .and_then(captured)
            .is_some_and(|name| {
                context
                    .policy
                    .drop_in_prefixes()
                    .any(|prefix| valid_file_name(name, prefix))
            });
        if !named || !left(&entry.metadata()?, context.admitted) {
            continue;
        }
        fs::remove_file(&path)?;
        tracing::info!(file = %path.display(), "a copy an agent left unfinished is removed");
    }
    Ok(())
}

fn left(meta: &fs::Metadata, admitted: u32) -> bool {
    meta.is_file()
        && meta.mode() & 0o7777 == CAPTURE_MODE
        && [geteuid().as_raw(), admitted].contains(&meta.uid())
}
