CREATE TABLE topics (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE nocase,
    goal TEXT NOT NULL
) STRICT;

CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    topic_id INTEGER NOT NULL REFERENCES topics (id),
    title TEXT NOT NULL,
    directory TEXT NOT NULL
) STRICT;

CREATE INDEX sessions_topic_id ON sessions (topic_id);
