SELECT
    topics.name,
    topics.goal,
    topics.note,
    topics.finished,
    count(sessions.id) AS sessions,
    coalesce(max(sessions.reopen), 0) AS parked,
    (
        SELECT count(*) FROM topic_pull_requests
        WHERE topic_pull_requests.topic_id = topics.id
    ) AS pull_requests
FROM topics
LEFT JOIN sessions ON topics.id = sessions.topic_id
WHERE topics.scope = ?
GROUP BY topics.id
ORDER BY topics.name;
