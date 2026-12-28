INSERT INTO sessions (id, topic_id, title, directory, model, reopen, agent)
VALUES (?, ?, ?, ?, ?, ?, ?)
ON CONFLICT (id) DO UPDATE SET
    topic_id = excluded.topic_id,
    title = excluded.title,
    directory = excluded.directory,
    model = excluded.model,
    reopen = excluded.reopen,
    agent = excluded.agent;
