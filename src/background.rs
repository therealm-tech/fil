//! Finds the pull requests opened by commands that went on in the background. Claude Code runs its
//! hook when such a command leaves the foreground, and none once it is over, so the servers read what
//! it writes.

use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use crate::pull_request;
use crate::store::{BackgroundOutput, Store, StoreError};

const POLL: Duration = Duration::from_secs(10);
/// How long a command may write nothing before it is taken for over.
const QUIET: Duration = Duration::from_hours(1);

/// Never ends. The outputs of every session are read, since the one that ran a command may be gone.
pub async fn watch(store: Store) {
    loop {
        if let Err(error) = collect(&store).await {
            tracing::debug!(%error, "background commands not read");
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn collect(store: &Store) -> Result<(), StoreError> {
    for output in store.background_outputs().await? {
        let (text, over) = match read(Path::new(&output.path)).await {
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::NotFound => (String::new(), true),
            Err(error) => {
                tracing::debug!(%error, path = output.path, "background command not read");
                continue;
            }
        };
        record(store, &output, &text).await?;
        if over {
            store.forget_background_output(&output.path).await?;
        }
    }
    Ok(())
}

async fn record(store: &Store, output: &BackgroundOutput, text: &str) -> Result<(), StoreError> {
    // The number at the end of a line still being written may lack digits.
    let written = text.rfind('\n').map_or("", |end| &text[..end]);
    for url in pull_request::alone_on_a_line(written) {
        store.record(&url, &output.session_id).await?;
        tracing::debug!(%url, session = output.session_id, "pull request found in the background");
    }
    Ok(())
}

/// What a command wrote, and whether it is over.
async fn read(path: &Path) -> std::io::Result<(String, bool)> {
    // Before the content, or what is written in between would be lost with the file.
    let modified = tokio::fs::metadata(path).await?.modified()?;
    let over = modified.elapsed().is_ok_and(|quiet| quiet >= QUIET);
    let content = tokio::fs::read(path).await?;
    Ok((String::from_utf8_lossy(&content).into_owned(), over))
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::SystemTime;

    use sqlx::SqlitePool;
    use tempfile::NamedTempFile;

    use super::*;
    use crate::pull_request::testing::url;

    fn output(text: &str) -> NamedTempFile {
        let file = NamedTempFile::new().unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    async fn following(pool: SqlitePool, path: &Path) -> Store {
        let store = Store::from(pool);
        store
            .follow_background_output(path.to_str().unwrap(), "s1")
            .await
            .unwrap();
        store
    }

    async fn found(store: &Store) -> Vec<String> {
        let opened = store.pull_requests_of_session("s1").await.unwrap();
        opened.into_iter().map(|opened| opened.url).collect()
    }

    #[sqlx::test]
    async fn a_pull_request_opened_in_the_background_joins_its_session(pool: SqlitePool) {
        let file = output("hooks passed\nhttps://github.com/o/r/pull/4\n");
        let store = following(pool, file.path()).await;

        collect(&store).await.unwrap();

        assert_eq!(found(&store).await, ["https://github.com/o/r/pull/4"]);
    }

    #[sqlx::test]
    async fn a_command_still_running_is_read_again(pool: SqlitePool) {
        let file = output("hooks passed\n");
        let store = following(pool, file.path()).await;
        collect(&store).await.unwrap();
        std::fs::write(&file, "hooks passed\nhttps://github.com/o/r/pull/4\n").unwrap();

        collect(&store).await.unwrap();

        assert_eq!(found(&store).await, ["https://github.com/o/r/pull/4"]);
    }

    #[sqlx::test]
    async fn a_detached_pull_request_does_not_come_back_from_the_same_output(pool: SqlitePool) {
        let file = output("https://github.com/o/r/pull/4\n");
        let store = following(pool, file.path()).await;
        collect(&store).await.unwrap();
        store.detach(&url(4)).await.unwrap();

        collect(&store).await.unwrap();

        assert_eq!(found(&store).await.len(), 0);
    }

    #[sqlx::test]
    async fn a_line_still_being_written_waits(pool: SqlitePool) {
        let file = output("https://github.com/o/r/pull/4");
        let store = following(pool, file.path()).await;

        collect(&store).await.unwrap();

        assert_eq!(found(&store).await.len(), 0);
    }

    #[sqlx::test]
    async fn a_command_quiet_for_long_is_read_a_last_time(pool: SqlitePool) {
        let file = output("https://github.com/o/r/pull/4\n");
        File::options()
            .write(true)
            .open(file.path())
            .unwrap()
            .set_modified(SystemTime::now() - QUIET)
            .unwrap();
        let store = following(pool, file.path()).await;

        collect(&store).await.unwrap();

        assert_eq!(found(&store).await, ["https://github.com/o/r/pull/4"]);
        assert_eq!(store.background_outputs().await.unwrap(), []);
    }

    #[sqlx::test]
    async fn an_output_that_is_gone_is_forgotten(pool: SqlitePool) {
        let directory = tempfile::tempdir().unwrap();
        let store = following(pool, &directory.path().join("gone.output")).await;

        collect(&store).await.unwrap();

        assert_eq!(store.background_outputs().await.unwrap(), []);
    }
}
