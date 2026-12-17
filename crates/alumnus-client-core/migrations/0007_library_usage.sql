CREATE TABLE library_usage (
    item TEXT PRIMARY KEY CHECK (json_valid(item)),
    connection TEXT,
    used_at INTEGER NOT NULL
) STRICT;

CREATE INDEX library_usage_connection ON library_usage(connection);
