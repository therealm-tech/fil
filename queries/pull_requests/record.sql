INSERT INTO pull_requests (url, session_id)
SELECT
    ?1 AS url,
    ?2 AS session_id
WHERE ?1 NOT IN (SELECT url FROM detached_pull_requests)
ON CONFLICT (url) DO UPDATE SET
    session_id = coalesce(pull_requests.session_id, excluded.session_id);
