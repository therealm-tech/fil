INSERT INTO sessions (id, topic_id, title, directory)
VALUES (?, ?, ?, ?)
ON CONFLICT (id) DO UPDATE SET
    topic_id = excluded.topic_id,
    title = excluded.title,
    directory = excluded.directory;
