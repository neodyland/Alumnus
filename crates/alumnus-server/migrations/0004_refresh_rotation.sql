ALTER TABLE local_sessions ADD COLUMN session_id BIGINT GENERATED ALWAYS AS IDENTITY UNIQUE;

CREATE TABLE spent_refresh_tokens (
    refresh_hash BYTEA PRIMARY KEY,
    session_id BIGINT NOT NULL REFERENCES local_sessions(session_id) ON DELETE CASCADE
);
CREATE INDEX spent_refresh_session ON spent_refresh_tokens(session_id);
