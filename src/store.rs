use std::fs::File;
use std::path::{Path, PathBuf};

use sqlx::migrate::{MigrateError, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use sqlx::{FromRow, SqlitePool};

use crate::backend::{AgentKind, Group};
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
    pub finished: bool,
}

impl Topic {
    pub fn group(&self) -> Group {
        Group {
            scope: self.scope.clone(),
            name: self.name.clone(),
        }
    }
}

/// What to change in a topic. What is left out stays.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub name: Option<TopicName>,
    pub goal: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, PartialEq, Eq, FromRow)]
pub struct TopicSummary {
    pub name: String,
    pub goal: String,
    pub note: Option<String>,
    pub finished: bool,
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

/// Where a command that went on in the background writes.
#[derive(Debug, PartialEq, Eq, FromRow)]
pub struct BackgroundOutput {
    pub path: String,
    /// The session that ran the command.
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Session {
    pub id: String,
    pub topic_id: i64,
    pub title: String,
    pub directory: String,
    pub model: Option<String>,
    /// Whether it was open when its topic was parked or finished, and has not been reopened since.
    pub reopen: bool,
    pub agent: AgentKind,
    /// The session that opened it with `session_start`.
    pub opened_by: Option<String>,
    /// Whether it closes once it says it is done.
    pub auto_close: bool,
    /// What came out of its work, from when it says it is done until it works again.
    pub report: Option<String>,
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

    pub async fn update_topic(&self, topic: &Topic, changes: &Changes) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE topics SET name = coalesce(?, name), goal = coalesce(?, goal), \
             note = coalesce(?, note) WHERE id = ?",
        )
        .bind(changes.name.as_ref().map(TopicName::as_str))
        .bind(&changes.goal)
        .bind(&changes.note)
        .bind(topic.id)
        .execute(&self.pool)
        .await
        .map_err(|error| match (error.as_database_error(), &changes.name) {
            (Some(e), Some(name)) if e.is_unique_violation() => {
                StoreError::TopicExists(name.clone())
            }
            _ => error.into(),
        })?;
        Ok(())
    }

    pub async fn topics(&self, scope: &str) -> Result<Vec<TopicSummary>, StoreError> {
        Ok(sqlx::query_as(include_str!("../queries/topics/list.sql"))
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
            "SELECT id, scope, name, goal, note, finished FROM topics WHERE scope = ? AND name = ?",
        )
        .bind(scope)
        .bind(name.as_str())
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn topic_of(&self, session: &str) -> Result<Option<Topic>, StoreError> {
        Ok(
            sqlx::query_as(include_str!("../queries/topics/of_session.sql"))
                .bind(session)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    pub async fn sessions(&self, topic: &Topic) -> Result<Vec<Session>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id, topic_id, title, directory, model, reopen, agent, opened_by, auto_close, \
             report FROM sessions WHERE topic_id = ? ORDER BY title",
        )
        .bind(topic.id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn session(&self, id: &str) -> Result<Option<Session>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id, topic_id, title, directory, model, reopen, agent, opened_by, auto_close, \
             report FROM sessions WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Parks or finishes a topic. A new `note` replaces the one it has, and `open` are the sessions
    /// to reopen with it, each with the agent it runs.
    pub async fn put_away(
        &self,
        topic: &Topic,
        note: Option<&str>,
        finished: bool,
        open: &[(&str, AgentKind)],
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("UPDATE topics SET note = coalesce(?, note), finished = ? WHERE id = ?")
            .bind(note)
            .bind(finished)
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

    /// Brings a finished topic back among the active ones.
    pub async fn reactivate(&self, topic: &Topic) -> Result<(), StoreError> {
        sqlx::query("UPDATE topics SET finished = 0 WHERE id = ?")
            .bind(topic.id)
            .execute(&self.pool)
            .await?;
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
        Ok(
            sqlx::query_as(include_str!("../queries/topics/of_pull_request.sql"))
                .bind(url.as_str())
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Remembers which session opened a pull request, which follows the topic of that session. Does
    /// nothing for one that was detached.
    pub async fn record(&self, url: &PullRequestUrl, session: &str) -> Result<(), StoreError> {
        sqlx::query(include_str!("../queries/pull_requests/record.sql"))
            .bind(url.as_str())
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn follow_background_output(
        &self,
        path: &str,
        session: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT OR IGNORE INTO background_outputs (path, session_id) VALUES (?, ?)")
            .bind(path)
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn background_outputs(&self) -> Result<Vec<BackgroundOutput>, StoreError> {
        Ok(
            sqlx::query_as("SELECT path, session_id FROM background_outputs")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn forget_background_output(&self, path: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM background_outputs WHERE path = ?")
            .bind(path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Hands a pull request to a session, whose topic it follows from then on.
    pub async fn hand_over(&self, url: &PullRequestUrl, session: &str) -> Result<(), StoreError> {
        self.take_back(url).await?;
        sqlx::query(include_str!("../queries/pull_requests/hand_over.sql"))
            .bind(url.as_str())
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Puts a pull request in a topic, whatever the topic of the session it belongs to.
    pub async fn attach(&self, url: &PullRequestUrl, topic: &Topic) -> Result<(), StoreError> {
        self.take_back(url).await?;
        sqlx::query(include_str!("../queries/pull_requests/attach.sql"))
            .bind(url.as_str())
            .bind(topic.id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Takes a pull request from its topic and its session, whose link would put it back in one.
    /// `record` leaves it out from then on.
    pub async fn detach(&self, url: &PullRequestUrl) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("INSERT OR IGNORE INTO detached_pull_requests (url) VALUES (?)")
            .bind(url.as_str())
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM pull_requests WHERE url = ?")
            .bind(url.as_str())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Lets a detached pull request be recorded again.
    async fn take_back(&self, url: &PullRequestUrl) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM detached_pull_requests WHERE url = ?")
            .bind(url.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The pull requests that are in a topic only through this session.
    pub async fn followers(&self, session: &str) -> Result<Vec<Opened>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT url, session_id FROM pull_requests \
             WHERE session_id = ? AND topic_id IS NULL ORDER BY id",
        )
        .bind(session)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Forgets a session, which leaves its topic with the pull requests that follow it.
    pub async fn forget_session(&self, id: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn report(&self, session: &str, report: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE sessions SET report = ? WHERE id = ?")
            .bind(report)
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Takes a report back, unless the session has made another one since.
    pub async fn withdraw_report(&self, session: &str, report: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE sessions SET report = NULL WHERE id = ? AND report = ?")
            .bind(session)
            .bind(report)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn save_session(&self, session: &Session) -> Result<(), StoreError> {
        sqlx::query(include_str!("../queries/sessions/upsert.sql"))
            .bind(&session.id)
            .bind(session.topic_id)
            .bind(&session.title)
            .bind(&session.directory)
            .bind(&session.model)
            .bind(session.reopen)
            .bind(session.agent)
            .bind(&session.opened_by)
            .bind(session.auto_close)
            .bind(&session.report)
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

    #[sqlx::test(migrations = false)]
    async fn a_topic_made_before_topics_could_finish_is_active(pool: SqlitePool) {
        let schema = include_str!("../migrations/0001_schema.sql");
        sqlx::raw_sql(schema).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO topics (scope, name, goal) VALUES ('', 'SBOM', '')")
            .execute(&pool)
            .await
            .unwrap();

        let migration = include_str!("../migrations/0003_finished_topics.sql");
        sqlx::raw_sql(migration).execute(&pool).await.unwrap();

        let topics = Store::from(pool).topics("").await.unwrap();
        assert!(!topics[0].finished);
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
