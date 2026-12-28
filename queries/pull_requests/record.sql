INSERT INTO pull_requests (url, session_id)
VALUES (?, ?)
ON CONFLICT (url) DO UPDATE SET
    session_id = coalesce(pull_requests.session_id, excluded.session_id);
