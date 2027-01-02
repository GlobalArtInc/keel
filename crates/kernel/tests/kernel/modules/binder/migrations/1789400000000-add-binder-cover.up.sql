CREATE TABLE binder_cover (
    id TEXT PRIMARY KEY
);

INSERT INTO binder_cover (id) VALUES ('plain');

ALTER TABLE binder_page
    ADD COLUMN cover_id TEXT NOT NULL DEFAULT 'plain' REFERENCES binder_cover(id),
    ADD COLUMN length INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN on_disk BOOLEAN NOT NULL DEFAULT false;

UPDATE binder_page SET length = char_length(title), on_disk = true;
