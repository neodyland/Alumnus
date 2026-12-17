CREATE TABLE host_stars (
    connection TEXT NOT NULL,
    team TEXT NOT NULL CHECK (team = '' OR connection <> ''),
    host TEXT NOT NULL,
    PRIMARY KEY (connection, team, host)
) STRICT;
