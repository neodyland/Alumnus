CREATE TABLE replica_backups (
    reset_id TEXT NOT NULL,
    server TEXT NOT NULL,
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    state TEXT NOT NULL CHECK (json_valid(state)),
    archived_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (reset_id, server, issuer, subject)
) STRICT;
