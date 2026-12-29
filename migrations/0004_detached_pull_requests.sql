-- The pull requests the user took out of their topic, which finding their URL again must not bring
-- back.
CREATE TABLE detached_pull_requests (
    url TEXT PRIMARY KEY
) STRICT;
