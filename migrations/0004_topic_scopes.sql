-- SQLite cannot change a UNIQUE constraint in place, so the table and those that refer to it are
-- made again.
DROP VIEW topic_pull_requests;
DROP INDEX sessions_topic_id;
ALTER TABLE topics RENAME TO former_topics;
ALTER TABLE sessions RENAME TO former_sessions;
ALTER TABLE pull_requests RENAME TO former_pull_requests;

CREATE TABLE topics (
    id INTEGER PRIMARY KEY,
    -- Empty outside every scope: SQLite takes two NULLs for different values.
    scope TEXT NOT NULL COLLATE nocase,
    name TEXT NOT NULL COLLATE nocase,
    goal TEXT NOT NULL,
    note TEXT,
    UNIQUE (scope, name)
) STRICT;

INSERT INTO topics (id, scope, name, goal, note)
SELECT
    id,
    '' AS scope,
    name,
    goal,
    note
FROM former_topics;

CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    topic_id INTEGER NOT NULL REFERENCES topics (id),
    title TEXT NOT NULL,
    directory TEXT NOT NULL,
    model TEXT,
    reopen INTEGER NOT NULL DEFAULT 0
) STRICT;

INSERT INTO sessions (id, topic_id, title, directory, model, reopen)
SELECT
    id,
    topic_id,
    title,
    directory,
    model,
    reopen
FROM former_sessions;

CREATE INDEX sessions_topic_id ON sessions (topic_id);

CREATE TABLE pull_requests (
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL UNIQUE,
    -- No foreign key: a session opens pull requests before it has a topic, so before fil knows it.
    session_id TEXT,
    topic_id INTEGER REFERENCES topics (id),
    CHECK (session_id IS NOT NULL OR topic_id IS NOT NULL)
) STRICT;

INSERT INTO pull_requests (id, url, session_id, topic_id)
SELECT
    id,
    url,
    session_id,
    topic_id
FROM former_pull_requests;

DROP TABLE former_pull_requests;
DROP TABLE former_sessions;
DROP TABLE former_topics;

CREATE VIEW topic_pull_requests AS
SELECT
    pull_requests.id,
    pull_requests.url,
    pull_requests.session_id,
    coalesce(pull_requests.topic_id, sessions.topic_id) AS topic_id
FROM pull_requests
LEFT JOIN sessions ON pull_requests.session_id = sessions.id;
