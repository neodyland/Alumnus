CREATE TABLE local_secrets (
    category TEXT NOT NULL,
    id TEXT NOT NULL,
    sealed BLOB NOT NULL,
    PRIMARY KEY (category, id)
) STRICT;
