CREATE TABLE sync_accounts (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    position BIGINT NOT NULL DEFAULT 0,
    history_floor BIGINT NOT NULL DEFAULT 0,
    creation_day DATE,
    creations_today INTEGER NOT NULL DEFAULT 0 CHECK (creations_today >= 0),
    UNIQUE (issuer, subject),
    CHECK (history_floor >= 0 AND history_floor <= position)
);

CREATE TABLE sync_records (
    account_id BIGINT NOT NULL REFERENCES sync_accounts (id) ON DELETE CASCADE,
    kind SMALLINT NOT NULL CHECK (kind IN (1, 2, 3, 4, 5)),
    item_id UUID NOT NULL,
    revision BIGINT NOT NULL CHECK (revision > 0),
    document JSONB,
    PRIMARY KEY (account_id, kind, item_id)
);

CREATE TABLE sync_changes (
    account_id BIGINT NOT NULL REFERENCES sync_accounts (id) ON DELETE CASCADE,
    revision BIGINT NOT NULL CHECK (revision > 0),
    mutation JSONB NOT NULL,
    accepted_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (account_id, revision)
);

CREATE TABLE sync_operations (
    account_id BIGINT NOT NULL REFERENCES sync_accounts (id) ON DELETE CASCADE,
    operation_id UUID NOT NULL,
    request_digest BYTEA NOT NULL,
    revision BIGINT NOT NULL CHECK (revision > 0),
    result JSONB NOT NULL,
    PRIMARY KEY (account_id, operation_id)
);

CREATE INDEX sync_records_live ON sync_records (account_id, revision) WHERE document IS NOT NULL;
CREATE INDEX sync_operations_retention ON sync_operations (account_id, revision);

CREATE TABLE team_vaults (
    id UUID PRIMARY KEY,
    stream_id BIGINT NOT NULL UNIQUE REFERENCES sync_accounts (id),
    name TEXT NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 200)
);

CREATE TABLE team_vault_members (
    vault_id UUID NOT NULL REFERENCES team_vaults (id) ON DELETE CASCADE,
    account_id BIGINT NOT NULL REFERENCES sync_accounts (id) ON DELETE CASCADE,
    role SMALLINT NOT NULL CHECK (role IN (1, 2, 3)),
    PRIMARY KEY (vault_id, account_id)
);

CREATE INDEX team_vault_members_by_account ON team_vault_members (account_id);
CREATE UNIQUE INDEX team_vault_one_owner ON team_vault_members (vault_id) WHERE role = 1;

CREATE TABLE team_vault_invites (
    token_digest BYTEA PRIMARY KEY,
    vault_id UUID NOT NULL REFERENCES team_vaults (id) ON DELETE CASCADE,
    role SMALLINT NOT NULL CHECK (role IN (2, 3)),
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX team_vault_invites_by_expiry ON team_vault_invites (expires_at);

CREATE TABLE local_users (
    id UUID PRIMARY KEY,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    disabled BOOLEAN NOT NULL DEFAULT FALSE,
    failures INTEGER NOT NULL DEFAULT 0,
    failures_until TIMESTAMPTZ NOT NULL DEFAULT '-infinity'
);

CREATE TABLE local_sessions (
    refresh_hash BYTEA PRIMARY KEY,
    access_hash BYTEA NOT NULL UNIQUE,
    user_id UUID NOT NULL REFERENCES local_users(id) ON DELETE CASCADE,
    access_until TIMESTAMPTZ NOT NULL,
    refresh_until TIMESTAMPTZ NOT NULL
);

CREATE INDEX local_sessions_user ON local_sessions (user_id);
CREATE INDEX local_sessions_expiry ON local_sessions (refresh_until);

