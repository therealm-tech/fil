INSERT INTO pull_requests (url, topic_id)
VALUES (?, ?)
ON CONFLICT (url) DO UPDATE SET
    topic_id = excluded.topic_id;
