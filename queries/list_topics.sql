SELECT
    topics.name,
    topics.goal,
    topics.note,
    count(sessions.id) AS sessions,
    coalesce(max(sessions.reopen), 0) AS parked
FROM topics
LEFT JOIN sessions ON topics.id = sessions.topic_id
GROUP BY topics.id
ORDER BY topics.name;
