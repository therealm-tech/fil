use std::fs::File;
use std::path::{Path, PathBuf};

use sqlx::migrate::{MigrateError, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use sqlx::{FromRow, SqlitePool};

use crate::backend::AgentKind;
use crate::pull_request::PullRequestUrl;
use crate::topic::TopicName;

static MIGRATIONS: Migrator = sqlx::migrate!();

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the topic `{0}` already exists")]
    TopicExists(TopicName),
    #[error("the database failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("the database could not be migrated: {0}")]
    Migration(#[from] MigrateError),
    #[error("the database files could not be prepared: {0}")]
    Files(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Topic {
    pub id: i64,
    /// Empty outside every scope.
    pub scope: String,
    pub name: String,
    pub goal: String,
    pub note: Option<String>,
}

impl Topic {
    /// The name the user sees where the topics of every scope are side by side.
    pub fn full_name(&self) -> String {
        if self.scope.is_empty() {
            self.name.clone()
        } else {
            format!("{} · {}", self.scope, self.name)
        }
    }
}

#[derive(Debug, PartialEq, Eq, FromRow)]
pub struct TopicSummary {
    pub name: String,
    pub goal: String,
    pub note: Option<String>,
    pub sessions: i64,
    /// Whether sessions wait to be reopened with the topic.
    pub parked: bool,
    pub pull_requests: i64,
}

#[derive(Debug, PartialEq, Eq, FromRow)]
pub struct Opened {
    pub url: String,
    /// The session that opened it, or took it on.
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Session {
    pub id: String,
    pub topic_id: i64,
    pub title: String,
    pub directory: String,
    pub model: Option<String>,
    /// Whether it was open when its topic was parked, and has not been reopened since.
    pub reopen: bool,
    pub agent: AgentKind,
}

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

/// Held until the file is dropped.
async fn lock(path: PathBuf) -> std::io::Result<File> {
    tokio::task::spawn_blocking(move || {
        let file = File::create(path)?;
        file.lock()?;
        Ok(file)
    })
    .await?
}

impl Store {
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Every session runs a process of its own. Without this lock, two of them opening a new
        // database at once fail with "database is locked" while it switches to WAL, or on each
        // other's migrations, which sqlx does not lock on SQLite.
        let opening = lock(path.with_extension("lock")).await?;
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePool::connect_with(options).await?;
        MIGRATIONS.run(&pool).await?;
        drop(opening);
        tracing::debug!(path = %path.display(), "database open");
        Ok(Self { pool })
    }

    pub async fn create_topic(
        &self,
        scope: &str,
        name: &TopicName,
        goal: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO topics (scope, name, goal) VALUES (?, ?, ?)")
            .bind(scope)
            .bind(name.as_str())
            .bind(goal)
            .execute(&self.pool)
            .await
            .map_err(|error| match error.as_database_error() {
                Some(e) if e.is_unique_violation() => StoreError::TopicExists(name.clone()),
                _ => error.into(),
            })?;
        Ok(())
    }

    pub async fn topics(&self, scope: &str) -> Result<Vec<TopicSummary>, StoreError> {
        Ok(sqlx::query_as(include_str!("../queries/list_topics.sql"))
            .bind(scope)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Puts a topic in a scope, unless its name is taken there.
    pub async fn move_topic(&self, topic: &Topic, scope: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE OR IGNORE topics SET scope = ? WHERE id = ?")
            .bind(scope)
            .bind(topic.id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn topic(&self, scope: &str, name: &TopicName) -> Result<Option<Topic>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id, scope, name, goal, note FROM topics WHERE scope = ? AND name = ?",
        )
        .bind(scope)
        .bind(name.as_str())
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn topic_of(&self, session: &str) -> Result<Option<Topic>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT topics.id, topics.scope, topics.name, topics.goal, topics.note FROM topics \
             INNER JOIN sessions ON topics.id = sessions.topic_id WHERE sessions.id = ?",
        )
        .bind(session)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn sessions(&self, topic: &Topic) -> Result<Vec<Session>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id, topic_id, title, directory, model, reopen, agent FROM sessions \
             WHERE topic_id = ? ORDER BY title",
        )
        .bind(topic.id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn session(&self, id: &str) -> Result<Option<Session>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id, topic_id, title, directory, model, reopen, agent FROM sessions WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Keeps `note` on the topic, and marks `open` as the sessions to reopen with it, each with the
    /// agent it runs.
    pub async fn park(
        &self,
        topic: &Topic,
        note: &str,
        open: &[(&str, AgentKind)],
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("UPDATE topics SET note = ? WHERE id = ?")
            .bind(note)
            .bind(topic.id)
            .execute(&mut *transaction)
            .await?;
        for (session, agent) in open {
            sqlx::query("UPDATE sessions SET reopen = 1, agent = ? WHERE id = ?")
                .bind(agent)
                .bind(session)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn pull_requests(&self, topic: &Topic) -> Result<Vec<Opened>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT url, session_id FROM topic_pull_requests WHERE topic_id = ? ORDER BY id",
        )
        .bind(topic.id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// What a session opened or took on, whatever the topic it is in.
    pub async fn pull_requests_of_session(&self, session: &str) -> Result<Vec<Opened>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT url, session_id FROM pull_requests WHERE session_id = ? ORDER BY id",
        )
        .bind(session)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The topic a pull request is in.
    pub async fn topic_of_pull_request(
        &self,
        url: &PullRequestUrl,
    ) -> Result<Option<Topic>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT topics.id, topics.scope, topics.name, topics.goal, topics.note FROM topics \
             INNER JOIN topic_pull_requests ON topics.id = topic_pull_requests.topic_id \
             WHERE topic_pull_requests.url = ?",
        )
        .bind(url.as_str())
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Remembers which session opened a pull request, which follows the topic of that session.
    pub async fn record(&self, url: &PullRequestUrl, session: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO pull_requests (url, session_id) VALUES (?, ?) \
             ON CONFLICT (url) DO UPDATE SET \
             session_id = coalesce(pull_requests.session_id, excluded.session_id)",
        )
        .bind(url.as_str())
        .bind(session)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Hands a pull request to a session, whose topic it follows from then on.
    pub async fn hand_over(&self, url: &PullRequestUrl, session: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO pull_requests (url, session_id) VALUES (?, ?) \
             ON CONFLICT (url) DO UPDATE SET session_id = excluded.session_id, topic_id = NULL",
        )
        .bind(url.as_str())
        .bind(session)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Puts a pull request in a topic, whatever the topic of the session it belongs to.
    pub async fn attach(&self, url: &PullRequestUrl, topic: &Topic) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO pull_requests (url, topic_id) VALUES (?, ?) \
             ON CONFLICT (url) DO UPDATE SET topic_id = excluded.topic_id",
        )
        .bind(url.as_str())
        .bind(topic.id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn save_session(&self, session: &Session) -> Result<(), StoreError> {
        sqlx::query(include_str!("../queries/upsert_session.sql"))
            .bind(&session.id)
            .bind(session.topic_id)
            .bind(&session.title)
            .bind(&session.directory)
            .bind(&session.model)
            .bind(session.reopen)
            .bind(session.agent)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
impl From<SqlitePool> for Store {
    fn from(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(raw: &str) -> TopicName {
        TopicName::parse(raw).unwrap()
    }

    #[sqlx::test]
    async fn refuses_a_second_topic_whose_name_differs_only_by_case(pool: SqlitePool) {
        let store = Store::from(pool);
        store.create_topic("", &name("SBOM"), "").await.unwrap();

        let result = store.create_topic("", &name("sbom"), "").await;

        assert!(matches!(result, Err(StoreError::TopicExists(_))));
    }

    #[sqlx::test(migrations = false)]
    async fn keeps_everything_when_scopes_then_agents_are_introduced(pool: SqlitePool) {
        let before: Vec<_> = MIGRATIONS.iter().filter(|m| m.version < 4).collect();
        for migration in before {
            sqlx::raw_sql(migration.sql.clone())
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::raw_sql(
            "INSERT INTO topics (id, name, goal, note) VALUES (7, 'SBOM', 'ship them', 'half'); \
             INSERT INTO sessions VALUES ('s1', 7, 'shared CI', '/work', 'opus', 1); \
             INSERT INTO pull_requests VALUES (1, 'https://github.com/o/r/pull/1', 's1', NULL);",
        )
        .execute(&pool)
        .await
        .unwrap();
        let after: Vec<_> = MIGRATIONS.iter().filter(|m| m.version >= 4).collect();

        for migration in after {
            sqlx::raw_sql(migration.sql.clone())
                .execute(&pool)
                .await
                .unwrap();
        }

        let store = Store::from(pool);
        let topic = store.topic("", &name("sbom")).await.unwrap().unwrap();
        assert_eq!((topic.id, topic.note.as_deref()), (7, Some("half")));
        let session = &store.sessions(&topic).await.unwrap()[0];
        assert_eq!(
            (session.model.as_deref(), session.reopen, session.agent),
            (Some("opus"), true, AgentKind::ClaudeCode)
        );
        assert_eq!(store.pull_requests(&topic).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn keeps_topics_across_processes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing/fil.db");
        let first = Store::open(&path).await.unwrap();
        first
            .create_topic("", &name("SBOM"), "ship them")
            .await
            .unwrap();

        let topic = Store::open(&path)
            .await
            .unwrap()
            .topic("", &name("SBOM"))
            .await;

        assert_eq!(topic.unwrap().unwrap().goal, "ship them");
    }

    #[tokio::test]
    async fn opens_from_several_processes_at_once_on_a_new_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fil.db");

        let results = tokio::join!(
            Store::open(&path),
            Store::open(&path),
            Store::open(&path),
            Store::open(&path)
        );

        for result in [results.0, results.1, results.2, results.3] {
            assert!(result.is_ok(), "{:?}", result.err());
        }
    }
}
