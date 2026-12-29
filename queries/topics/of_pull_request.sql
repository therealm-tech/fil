SELECT
    topics.id,
    topics.scope,
    topics.name,
    topics.goal,
    topics.note,
    topics.finished
FROM topics
INNER JOIN topic_pull_requests ON topics.id = topic_pull_requests.topic_id
WHERE topic_pull_requests.url = ?;
