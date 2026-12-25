CREATE TABLE pull_requests (
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL UNIQUE,
    -- No foreign key: a session opens pull requests before it has a topic, so before fil knows it.
    session_id TEXT,
    topic_id INTEGER REFERENCES topics (id),
    CHECK (session_id IS NOT NULL OR topic_id IS NOT NULL)
) STRICT;

CREATE VIEW topic_pull_requests AS
SELECT
    pull_requests.id,
    pull_requests.url,
    pull_requests.session_id,
    coalesce(pull_requests.topic_id, sessions.topic_id) AS topic_id
FROM pull_requests
LEFT JOIN sessions ON pull_requests.session_id = sessions.id;
