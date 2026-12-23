use keel_testkit::tokio;

use crate::dns_peer::peered;
use crate::support::{Site, composed, rows};

const REFERENCES: &str = "SELECT c.conrelid::regclass::text || '.' || a.attname FROM pg_constraint c \
     JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = ANY (c.conkey) \
     WHERE c.contype = 'f' AND c.confrelid = 'keel_account'::regclass ORDER BY 1";

const CHECKED: [(&str, &str); 15] = [
    ("keel_account.parent_id", "keel.account.list"),
    ("keel_principal.account_id", "keel.principal.list"),
    ("dns_zone.account_id", "dns.zone.list"),
    ("dns_record.account_id", "dns_zone"),
    ("dns_template.account_id", "dns.template.list"),
    ("hosting_user.account_id", "hosting.user.list"),
    ("hosting_site.account_id", "hosting_user"),
    ("hosting_database.account_id", "hosting_user"),
    ("hosting_database_user.account_id", "hosting_user"),
    ("hosting_ftp_user.account_id", "hosting_site"),
    ("hosting_backup.account_id", "hosting_site"),
    ("hosting_backup_schedule.account_id", "hosting_site"),
    ("hosting_certificate.account_id", "hosting_site"),
    ("hosting_mail_domain.account_id", "hosting.mail.domain.list"),
    ("hosting_mailbox.account_id", "hosting_mail_domain"),
];

const UNCHECKED: [&str; 3] = [
    "dns_service.account_id",
    "hosting_site_service.account_id",
    "svc_service.account_id",
];

const TRACES: [&str; 10] = [
    "auth_grant.account_id",
    "auth_session.account_id",
    "auth_token.account_id",
    "dns_account.account_id",
    "keel_limit.account_id",
    "notify_message.account_id",
    "notify_problem.account_id",
    "settings_value.scope_id",
    "webhook_delivery.account_id",
    "webhook_subscription.account_id",
];

#[tokio::test]
async fn every_table_that_points_at_an_account_is_checked_by_the_undo_or_is_a_trace() {
    let site = Site::new();
    let harness = peered(composed(&site))
        .product(&keel_dns::MANIFEST)
        .enabled(["panel", "dns"])
        .module(&keel_system::svc::MODULE)
        .boot()
        .await;
    let found = rows(&harness, REFERENCES).await;
    let mut listed: Vec<&str> = CHECKED
        .iter()
        .map(|(table, _)| *table)
        .chain(UNCHECKED)
        .chain(TRACES)
        .collect();
    listed.sort_unstable();
    assert_eq!(found, listed);
    harness.finish().await;
}
