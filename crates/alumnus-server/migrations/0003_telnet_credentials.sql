ALTER TABLE team_host_credentials
    ADD COLUMN protocol TEXT NOT NULL DEFAULT 'ssh' CHECK (protocol IN ('ssh', 'telnet')),
    DROP CONSTRAINT team_host_credentials_pkey,
    ADD PRIMARY KEY (vault_id, host_id, protocol);
