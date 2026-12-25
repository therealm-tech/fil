SELECT
    topics.name,
    topics.goal,
    count(sessions.id) AS sessions
FROM topics
LEFT JOIN sessions ON topics.id = sessions.topic_id
GROUP BY topics.id
ORDER BY topics.name;
