use std::collections::BTreeSet;
use std::process::ExitCode;

use keel_kube_client::account::{Level, manifest};
use keel_kube_client::{Namespace, Scope};

fn main() -> ExitCode {
    let mut words = std::env::args().skip(1);
    let level = match words.next().as_deref() {
        Some("view") => Level::View,
        Some("work") => Level::Work,
        Some("full") => Level::Full,
        _ => {
            eprintln!("usage: manifest view|work|full [namespace ...]");
            return ExitCode::from(2);
        }
    };
    let named: Result<BTreeSet<_>, _> = words.map(|word| Namespace::parse(&word)).collect();
    let scope = match named {
        Ok(named) if named.is_empty() => Scope::All,
        Ok(named) => Scope::Named(named),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    print!("{}", manifest(level, &scope, false));
    ExitCode::SUCCESS
}
