ALTER TABLE team_vaults ADD COLUMN archived BOOLEAN NOT NULL DEFAULT FALSE;

CREATE TABLE team_host_credentials (
    vault_id UUID NOT NULL REFERENCES team_vaults (id) ON DELETE CASCADE,
    host_id UUID NOT NULL,
    revision UUID NOT NULL,
    ciphertext BYTEA NOT NULL,
    PRIMARY KEY (vault_id, host_id)
);

ALTER TABLE sync_accounts ADD COLUMN interface_theme JSONB;
