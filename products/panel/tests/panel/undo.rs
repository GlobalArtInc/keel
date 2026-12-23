use keel_testkit::tokio;

use crate::dns_peer::peered;
use crate::support::{Site, composed, rows};

const REFERENCES: &str = "SELECT DISTINCT c.conrelid::regclass::text FROM pg_constraint c \
     WHERE c.contype = 'f' AND c.confrelid = 'keel_account'::regclass \
     AND left(c.conrelid::regclass::text, 5) <> 'keel_' ORDER BY 1";

#[tokio::test]
async fn every_table_that_points_at_an_account_is_a_trace_or_has_a_word_of_the_undo() {
    let site = Site::new();
    let harness = peered(composed(&site))
        .product(&keel_dns::MANIFEST)
        .enabled(["panel", "dns"])
        .module(&keel_system::svc::MODULE)
        .boot()
        .await;
    let found = rows(&harness, REFERENCES).await;
    let mut known: Vec<&str> = keel_import::TRACES
        .into_iter()
        .chain(keel_import::WORDS.iter().map(|(table, _)| *table))
        .collect();
    known.sort_unstable();
    known.dedup();
    assert_eq!(found, known);
    harness.finish().await;
}
