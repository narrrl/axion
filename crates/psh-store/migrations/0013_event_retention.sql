-- Old events are deleted after a retention period; this finds them without
-- scanning the whole table.
CREATE INDEX volume_events_created ON volume_events(created_at);
