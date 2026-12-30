CREATE UNIQUE INDEX hosting_mail_domain_id_account_id ON hosting_mail_domain (id, account_id);

CREATE TABLE hosting_mail_key (
    id           TEXT PRIMARY KEY,
    account_id   TEXT NOT NULL REFERENCES keel_account(id) ON DELETE RESTRICT,
    domain_id    TEXT NOT NULL,
    selector     TEXT NOT NULL,
    public_key   TEXT NOT NULL,
    sealed       TEXT NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('new', 'signing', 'retired')),
    created_at   TIMESTAMPTZ NOT NULL,
    published_at TIMESTAMPTZ,
    seen_at      TIMESTAMPTZ,
    signing_at   TIMESTAMPTZ,
    retired_at   TIMESTAMPTZ,
    error        TEXT,
    UNIQUE (domain_id, selector),
    FOREIGN KEY (domain_id, account_id) REFERENCES hosting_mail_domain (id, account_id)
        ON UPDATE CASCADE ON DELETE CASCADE
);

CREATE INDEX hosting_mail_key_account_id ON hosting_mail_key (account_id);
CREATE UNIQUE INDEX hosting_mail_key_new ON hosting_mail_key (domain_id) WHERE state = 'new';
CREATE UNIQUE INDEX hosting_mail_key_signing ON hosting_mail_key (domain_id) WHERE state = 'signing';
