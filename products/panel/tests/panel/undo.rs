use keel_testkit::tokio;

use crate::dns_peer::peered;
use crate::support::{Site, composed, rows};

const REFERENCES: &str = "SELECT DISTINCT c.conrelid::regclass::text FROM pg_constraint c \
     WHERE c.contype = 'f' AND c.confrelid = 'keel_account'::regclass AND c.conparentid = 0";
const KERNEL: [&str; 3] = ["keel_account", "keel_limit", "keel_principal"];

#[tokio::test]
async fn every_table_that_points_at_an_account_is_a_trace_or_has_a_word_of_the_undo() {
    let site = Site::new();
    let harness = peered(composed(&site))
        .product(&keel_dns::MANIFEST)
        .enabled(["panel", "dns"])
        .module(&keel_system::svc::MODULE)
        .boot()
        .await;
    let mut tables = rows(&harness, REFERENCES).await;
    tables.sort_unstable();
    let (kernel, found): (Vec<String>, Vec<String>) = tables
        .into_iter()
        .partition(|table| table.starts_with("keel_"));
    assert_eq!(kernel, KERNEL);
    let mut known: Vec<&str> = keel_import::TRACES
        .into_iter()
        .chain(keel_import::WORDS.iter().map(|(table, _)| *table))
        .collect();
    known.sort_unstable();
    known.dedup();
    assert_eq!(found, known);
    harness.finish().await;
}
