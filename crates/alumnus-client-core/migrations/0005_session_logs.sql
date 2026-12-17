CREATE TABLE session_logs (
    id TEXT PRIMARY KEY,
    protocol TEXT NOT NULL,
    target TEXT NOT NULL,
    started INTEGER NOT NULL,
    updated INTEGER NOT NULL,
    connected INTEGER,
    ended INTEGER,
    outcome TEXT,
    recording INTEGER NOT NULL,
    truncated INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX session_logs_started ON session_logs(started DESC);
CREATE INDEX session_logs_updated ON session_logs(updated);

CREATE TABLE session_output (
    session_id TEXT NOT NULL REFERENCES session_logs(id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL,
    sealed BLOB NOT NULL,
    PRIMARY KEY (session_id, sequence)
) STRICT;
