SELECT
    topics.id,
    topics.scope,
    topics.name,
    topics.goal,
    topics.note
FROM topics
INNER JOIN sessions ON topics.id = sessions.topic_id
WHERE sessions.id = ?;
