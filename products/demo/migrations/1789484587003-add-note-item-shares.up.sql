ALTER TABLE note_item
    ADD COLUMN shares JSONB NOT NULL DEFAULT '[]'::jsonb;
