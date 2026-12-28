INSERT INTO pull_requests (url, session_id)
VALUES (?, ?)
ON CONFLICT (url) DO UPDATE SET
    session_id = excluded.session_id,
    topic_id = NULL;
