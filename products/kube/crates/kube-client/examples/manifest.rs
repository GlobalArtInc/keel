use std::collections::BTreeSet;
use std::process::ExitCode;

use keel_kube_client::account::{CustomKind, Level, Switches, cleanup, manifest};
use keel_kube_client::{Namespace, Scope};

fn main() -> ExitCode {
    let mut words = std::env::args().skip(1);
    let level = match words.next().as_deref() {
        Some("view") => Level::View,
        Some("work") => Level::Work,
        Some("full") => Level::Full,
        Some("cleanup") => {
            println!("{}", cleanup());
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("usage: manifest cleanup|view|work|full [namespace ...] [plural.group ...]");
            return ExitCode::from(2);
        }
    };
    let (custom, named): (Vec<String>, Vec<String>) = words.partition(|word| word.contains('.'));
    let named: Result<BTreeSet<_>, _> = named.iter().map(|word| Namespace::parse(word)).collect();
    let custom: Result<Vec<_>, _> = custom
        .iter()
        .filter_map(|word| word.split_once('.'))
        .map(|(plural, group)| CustomKind::new(group, plural))
        .collect();
    let (scope, custom) = match (named, custom) {
        (Ok(named), Ok(custom)) if named.is_empty() => (Scope::All, custom),
        (Ok(named), Ok(custom)) => (Scope::Named(named), custom),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    print!("{}", manifest(level, &scope, Switches::default(), &custom));
    ExitCode::SUCCESS
}
