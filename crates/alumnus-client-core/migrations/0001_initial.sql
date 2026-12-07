CREATE TABLE local_records (
    kind TEXT NOT NULL CHECK (kind IN ('profile', 'group', 'snippet', 'snippet_package', 'forwarding_rule')),
    item_id TEXT NOT NULL,
    document TEXT NOT NULL CHECK (json_valid(document)),
    PRIMARY KEY (kind, item_id)
) STRICT;

CREATE TABLE shell_history (
    id INTEGER PRIMARY KEY,
    command TEXT NOT NULL
) STRICT;

CREATE TABLE known_hosts (
    host TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    algorithm TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    public_key BLOB NOT NULL,
    PRIMARY KEY (host, port)
) STRICT;

CREATE TABLE replicas (
    server TEXT NOT NULL,
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    state TEXT NOT NULL CHECK (json_valid(state)),
    PRIMARY KEY (server, issuer, subject)
) STRICT;

CREATE TABLE cloud_settings (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    configuration TEXT NOT NULL CHECK (json_valid(configuration))
) STRICT;

CREATE TABLE cloud_ssh_secrets (
    connection TEXT NOT NULL,
    category INTEGER NOT NULL CHECK (category IN (0, 1, 2, 3)),
    secret_id TEXT NOT NULL,
    PRIMARY KEY (connection, category, secret_id)
) STRICT;

CREATE TABLE ssh_keys (
    id TEXT PRIMARY KEY,
    metadata TEXT NOT NULL CHECK (json_valid(metadata)),
    nonce BLOB NOT NULL CHECK (length(nonce) = 12),
    ciphertext BLOB NOT NULL CHECK (length(ciphertext) >= 16),
    wrapping_key TEXT
) STRICT;

CREATE TABLE appearance (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    preferences TEXT NOT NULL CHECK (json_valid(preferences))
) STRICT;
