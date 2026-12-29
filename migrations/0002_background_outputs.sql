-- What commands moved to the background write, where the pull requests they open show up.
CREATE TABLE background_outputs (
    path TEXT PRIMARY KEY,
    session_id TEXT NOT NULL
) STRICT;
