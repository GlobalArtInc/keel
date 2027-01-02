use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use keel_sdk::ModuleDef;
use keel_sdk::migrator::Migrations;
use keel_sdk::system::BackupTable;

use super::{BackupError, dump};
use crate::loader::{Graph, MigrateError};
use crate::migrations::{KERNEL, LEDGER};
use crate::storage::{Storage, StorageError};

const NAME: &str = "name";

#[derive(Debug)]
pub struct Ledgers(BTreeMap<String, BTreeSet<String>>);

impl Ledgers {
    pub fn read(archive: &Path, dir: &Path, tables: &[BackupTable]) -> Result<Self, BackupError> {
        let unusable = |reason: String| BackupError::Archive {
            path: archive.to_owned(),
            reason,
        };
        let mut ledgers = BTreeMap::new();
        let ledger = |table: &&BackupTable| dump::is_ledger(&table.name) && plain(&table.name);
        for table in tables.iter().filter(ledger) {
            let path = dump::file_of(dir, &table.name);
            let text = fs::read_to_string(&path).map_err(|source| BackupError::Read {
                path: path.clone(),
                source,
            })?;
            let recorded = table
                .columns
                .iter()
                .position(|column| column == NAME)
                .and_then(|index| names(&text, index))
                .ok_or_else(|| unusable(format!("its {} does not parse", table.name)))?;
            ledgers.insert(table.name.clone(), recorded);
        }
        if ledgers.get(LEDGER).is_none_or(BTreeSet::is_empty) {
            return Err(unusable(format!("it carries no {LEDGER}")));
        }
        Ok(Self(ledgers))
    }

    fn of(&self, def: &ModuleDef) -> Option<(&'static Migrations, &BTreeSet<String>)> {
        let catalogue = def.migrations?;
        Some((catalogue, self.0.get(catalogue.ledger())?))
    }

    pub fn disabled(&self, graph: &Graph) -> Vec<String> {
        let loaded = graph.ids();
        let holds = |def: &ModuleDef| !loaded.contains(&def.id) && self.of(def).is_some();
        graph
            .manifests()
            .iter()
            .filter(|product| {
                let bridged = product.bridges.iter();
                product.modules.iter().any(|def| holds(def))
                    || bridged
                        .flat_map(|bridge| [bridge.local, bridge.remote])
                        .any(holds)
            })
            .map(|product| product.id.to_owned())
            .collect()
    }

    pub fn dormant(&self, graph: &Graph, wide: &Graph) -> Vec<&'static ModuleDef> {
        let loaded = graph.ids();
        let mut needed: BTreeSet<&'static str> = BTreeSet::new();
        let mut dormant: Vec<&'static ModuleDef> = Vec::new();
        for def in wide.modules().iter().rev() {
            let counts = self.of(def).is_some() || needed.contains(def.id);
            if counts && !loaded.contains(&def.id) {
                needed.extend(def.requires);
                dormant.push(def);
            }
        }
        dormant.reverse();
        dormant
    }
}

struct Step {
    module: &'static str,
    catalogue: &'static Migrations,
    held: Vec<String>,
}

pub struct Replay(Vec<Step>);

impl Replay {
    pub fn new(
        ledgers: &Ledgers,
        modules: impl IntoIterator<Item = &'static ModuleDef>,
    ) -> Result<Self, BackupError> {
        let kernel = ledgers
            .0
            .get(LEDGER)
            .map(|recorded| (crate::keel::MODULE.id, &KERNEL, recorded));
        let carried = modules.into_iter().filter_map(|def| {
            ledgers
                .of(def)
                .map(|(own, recorded)| (def.id, own, recorded))
        });
        let mut steps = Vec::new();
        for (module, catalogue, recorded) in kernel.into_iter().chain(carried) {
            let names: Vec<String> = catalogue
                .all()
                .map_err(|source| failed(module)(source.into()))?
                .into_iter()
                .map(|migration| migration.name)
                .collect();
            let held = held(&names, recorded).map_err(|migration| BackupError::Schema {
                module: module.to_owned(),
                migration,
            })?;
            steps.push(Step {
                module,
                catalogue,
                held,
            });
        }
        Ok(Self(steps))
    }

    pub async fn bring_up(&self, stage: &Storage) -> Result<(), MigrateError> {
        for step in &self.0 {
            for name in &step.held {
                let marked = stage.mark(step.catalogue, name).await;
                marked.map_err(failed(step.module))?;
            }
            let applied = stage.apply(step.catalogue).await;
            applied.map_err(failed(step.module))?;
        }
        Ok(())
    }

    pub async fn let_go(&self, stage: &Storage) -> Result<(), MigrateError> {
        for step in &self.0 {
            for name in &step.held {
                let unmarked = stage.unmark(step.catalogue, name).await;
                unmarked.map_err(failed(step.module))?;
            }
        }
        Ok(())
    }
}

pub fn failed(module: &str) -> impl FnOnce(StorageError) -> MigrateError {
    let module = module.to_owned();
    move |source| MigrateError::Module { module, source }
}

fn plain(name: &str) -> bool {
    name.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn names(text: &str, column: usize) -> Option<BTreeSet<String>> {
    text.lines()
        .map(|line| line.split('\t').nth(column).map(str::to_owned))
        .collect()
}

fn held(carried: &[String], recorded: &BTreeSet<String>) -> Result<Vec<String>, String> {
    match recorded.iter().find(|name| !carried.contains(name)) {
        Some(unknown) => Err(unknown.clone()),
        None => Ok(carried
            .iter()
            .filter(|name| !recorded.contains(*name))
            .cloned()
            .collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_ledger_is_read_by_the_column_that_holds_the_names() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Path::new("/srv/site.tar.zst");
        let table = |name: &str, columns: &[&str]| BackupTable {
            name: name.to_owned(),
            columns: columns.iter().map(|name| (*name).to_owned()).collect(),
        };
        let tables = [
            table("keel_migration", &["id", "timestamp", "name"]),
            table("keel_migration_checksum", &["name", "checksum"]),
            table("keel_migration_beta", &["name", "id"]),
            table("keel_kv", &["key", "value"]),
        ];
        fs::write(
            dir.path().join("keel_migration.copy"),
            "1\t10\tOne10\n2\t20\tTwo20\n",
        )
        .unwrap();
        fs::write(dir.path().join("keel_migration_beta.copy"), "Beta30\t1\n").unwrap();
        let ledgers = Ledgers::read(archive, dir.path(), &tables).unwrap();
        assert_eq!(
            ledgers.0,
            BTreeMap::from([
                ("keel_migration".to_owned(), set(&["One10", "Two20"])),
                ("keel_migration_beta".to_owned(), set(&["Beta30"])),
            ])
        );

        for (tables, text) in [
            (&tables[2..], "1\t10\tOne10\n"),
            (&tables[..1], ""),
            (&tables[..1], "1\t10\n"),
        ] {
            fs::write(dir.path().join("keel_migration.copy"), text).unwrap();
            let refused = Ledgers::read(archive, dir.path(), tables).unwrap_err();
            assert!(
                matches!(&refused, BackupError::Archive { path, .. } if path == archive),
                "{refused}"
            );
        }
    }

    #[test]
    fn what_the_archive_never_had_is_held_back_even_below_what_it_had() {
        let carried = ["One10", "Two20", "Three30"].map(str::to_owned);
        let plan = |recorded: &[&str]| held(&carried, &set(recorded));
        assert_eq!(plan(&["One10", "Two20", "Three30"]), Ok(Vec::new()));
        assert_eq!(plan(&["One10", "Three30"]), Ok(vec!["Two20".to_owned()]));
        assert_eq!(plan(&["One10", "Four40"]), Err("Four40".to_owned()));
    }
}
