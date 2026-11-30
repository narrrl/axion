-- Nodes and revisions a public link's visitor made, by visitor session, so
-- the visitor may remove them again (`remove-mine`). NULL for everything
-- made by a signed-in user.
ALTER TABLE links ADD COLUMN visitor_session TEXT;
ALTER TABLE revisions ADD COLUMN visitor_session TEXT;
