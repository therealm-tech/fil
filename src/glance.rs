//! What the user sees of pull requests without asking: a line beside each session, and one beside
//! its topic. Each session keeps its own up to date for as long as its server runs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::backend::{Backend, BackendError, Glance};
use crate::forge::{Checks, Forge, PullRequest, PullRequestState, Review};
use crate::pull_request::PullRequestUrl;
use crate::store::{Opened, Store, StoreError};

/// How long a pull request opened by the session takes to appear.
const POLL: Duration = Duration::from_secs(10);
const REFRESH: Duration = Duration::from_secs(120);

/// What fits in a narrow side bar.
const MAX_CHARS: usize = 23;

/// What a pull request waits for, the most pressing first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mark {
    Failing,
    Held,
    Unknown,
    Pending,
    Passing,
    Nothing,
}

impl Mark {
    /// `None` for a pull request that is over.
    fn of(read: Option<&PullRequest>) -> Option<Self> {
        let Some(read) = read else {
            return Some(Self::Unknown);
        };
        match read.state {
            PullRequestState::Merged | PullRequestState::Closed => return None,
            PullRequestState::Unknown => return Some(Self::Unknown),
            PullRequestState::Draft | PullRequestState::Open => {}
        }
        Some(match read.checks {
            Some(Checks::Failing) => Self::Failing,
            _ if read.conflicts || read.review == Some(Review::ChangesRequested) => Self::Held,
            Some(Checks::Pending) => Self::Pending,
            Some(Checks::Passing) => Self::Passing,
            None => Self::Nothing,
        })
    }

    fn symbol(self) -> &'static str {
        match self {
            Self::Failing => " ✗",
            Self::Held => " ⚠",
            Self::Unknown => " ?",
            Self::Pending => " …",
            Self::Passing => " ✓",
            Self::Nothing => "",
        }
    }
}

type Read = HashMap<PullRequestUrl, PullRequest>;

fn marks<'a>(urls: &'a [PullRequestUrl], read: &Read) -> Vec<(Mark, &'a PullRequestUrl)> {
    let mut marks: Vec<_> = urls
        .iter()
        .filter_map(|url| Some((Mark::of(read.get(url))?, url)))
        .collect();
    marks.sort_by_key(|(mark, _)| *mark);
    marks
}

/// `#14 ✗ !8 … +3`: what presses the most first, since the rest is what gets cut.
fn of_session(urls: &[PullRequestUrl], read: &Read) -> Option<String> {
    let marks = marks(urls, read);
    let mut line = String::new();
    for (at, (mark, url)) in marks.iter().enumerate() {
        let next = format!("{}{}", url.short(), mark.symbol());
        let left = marks.len() - at;
        let more = format!(" +{left}");
        let room = if left > 1 { more.chars().count() } else { 0 };
        if at > 0 && line.chars().count() + 1 + next.chars().count() + room > MAX_CHARS {
            line.push_str(&more);
            break;
        }
        if at > 0 {
            line.push(' ');
        }
        line.push_str(&next);
    }
    Some(line).filter(|line| !line.is_empty())
}

/// `4 PRs · 1 ✗ · 1 ⚠`
fn of_topic(urls: &[PullRequestUrl], read: &Read) -> Option<String> {
    let marks = marks(urls, read);
    let count = |wanted| marks.iter().filter(|(mark, _)| *mark == wanted).count();
    let mut line = match marks.len() {
        0 => return None,
        1 => "1 PR".to_owned(),
        many => format!("{many} PRs"),
    };
    for mark in [Mark::Failing, Mark::Held] {
        match count(mark) {
            0 => {}
            some => line = format!("{line} · {some}{}", mark.symbol()),
        }
    }
    Some(line)
}

/// The pull requests to show, and where.
#[derive(Debug, Default, PartialEq, Eq)]
struct Shown {
    session: Vec<PullRequestUrl>,
    topic: Option<(String, Vec<PullRequestUrl>)>,
}

pub struct Watch<B, F> {
    pub store: Store,
    pub backend: Arc<B>,
    pub forge: Arc<F>,
    pub session: String,
}

fn urls(opened: &[Opened]) -> Vec<PullRequestUrl> {
    opened
        .iter()
        .filter_map(|opened| PullRequestUrl::parse(&opened.url).ok())
        .collect()
}

impl<B: Backend, F: Forge> Watch<B, F> {
    /// Runs until the backend turns out to have nowhere to show anything.
    pub async fn run(self) {
        let mut merged = Read::new();
        let mut last = Shown::default();
        let mut read_at = None::<Instant>;
        let mut waiting = None;
        loop {
            match self.shown().await {
                Ok(shown) => {
                    let due = read_at.is_none_or(|at| at.elapsed() >= REFRESH);
                    if due || shown != last {
                        waiting = Some(self.read(&shown, &mut merged).await);
                        last = shown;
                        read_at = Some(Instant::now());
                    }
                }
                Err(error) => tracing::debug!(%error, "pull requests not listed"),
            }
            // A session is not displayed yet while it starts, so its line waits for the next turn.
            if let Some(glance) = &waiting {
                match self.backend.glance(glance.clone()).await {
                    Ok(()) => waiting = None,
                    Err(BackendError::Unsupported) => return,
                    Err(error) => tracing::debug!(%error, "pull requests not shown"),
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }

    async fn shown(&self) -> Result<Shown, StoreError> {
        let session = urls(&self.store.pull_requests_of_session(&self.session).await?);
        let topic = match self.store.topic_of(&self.session).await? {
            Some(topic) => {
                let opened = self.store.pull_requests(&topic).await?;
                Some((topic.full_name(), urls(&opened)))
            }
            None => None,
        };
        Ok(Shown { session, topic })
    }

    /// `merged` keeps what no longer changes, so that a long-lived topic does not ask for all its
    /// past each time.
    async fn read(&self, shown: &Shown, merged: &mut Read) -> Glance {
        let of_topic_urls = shown.topic.iter().flat_map(|(_, urls)| urls);
        let wanted: HashSet<_> = shown.session.iter().chain(of_topic_urls).collect();
        let wanted: Vec<_> = wanted
            .into_iter()
            .filter(|url| !merged.contains_key(url))
            .cloned()
            .collect();
        let mut read = if wanted.is_empty() {
            Read::new()
        } else {
            self.forge.pull_requests(wanted).await
        };
        for (url, pull_request) in &read {
            if pull_request.state == PullRequestState::Merged {
                merged.insert(url.clone(), pull_request.clone());
            }
        }
        read.extend(merged.clone());
        Glance {
            session: self.session.clone(),
            line: of_session(&shown.session, &read),
            topic: shown
                .topic
                .as_ref()
                .map(|(name, urls)| (name.clone(), of_topic(urls, &read))),
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::SqlitePool;
    use tokio::sync::mpsc;

    use super::*;
    use crate::backend::{Detached, MockBackend};
    use crate::forge::MockForge;
    use crate::store::Session;
    use crate::topic::TopicName;

    fn url(number: usize) -> PullRequestUrl {
        PullRequestUrl::parse(&format!("https://github.com/o/r/pull/{number}")).unwrap()
    }

    fn open(checks: Option<Checks>) -> PullRequest {
        PullRequest {
            title: String::new(),
            state: PullRequestState::Open,
            checks,
            review: None,
            conflicts: false,
        }
    }

    fn merged() -> PullRequest {
        PullRequest {
            state: PullRequestState::Merged,
            ..open(None)
        }
    }

    fn lines(read: Vec<PullRequest>) -> (Option<String>, Option<String>) {
        let urls: Vec<_> = (1..=read.len()).map(url).collect();
        let read = urls.iter().cloned().zip(read).collect();
        (of_session(&urls, &read), of_topic(&urls, &read))
    }

    #[test]
    fn what_presses_the_most_comes_first() {
        let conflicting = PullRequest {
            conflicts: true,
            ..open(Some(Checks::Passing))
        };

        let (session, topic) = lines(vec![
            open(Some(Checks::Passing)),
            conflicting,
            open(Some(Checks::Failing)),
        ]);

        assert_eq!(session.as_deref(), Some("#3 ✗ #2 ⚠ #1 ✓"));
        assert_eq!(topic.as_deref(), Some("3 PRs · 1 ✗ · 1 ⚠"));
    }

    #[test]
    fn a_long_line_says_how_many_it_leaves_out() {
        for count in 1..=30 {
            let (session, _) = lines(vec![open(Some(Checks::Pending)); count]);

            let line = session.unwrap();
            let shown = line.matches('#').count();
            let left = line
                .split_once('+')
                .map_or(0, |(_, left)| left.parse::<usize>().unwrap());
            assert_eq!(shown + left, count, "{line}");
            assert!(line.chars().count() <= MAX_CHARS, "{line}");
        }
    }

    #[test]
    fn nothing_is_said_of_what_is_over() {
        let lines = lines(vec![merged(), merged()]);

        assert_eq!(lines, (None, None));
    }

    #[test]
    fn one_that_cannot_be_read_is_not_hidden() {
        let line = of_session(&[url(1)], &Read::new());

        assert_eq!(line.as_deref(), Some("#1 ?"));
    }

    #[sqlx::test]
    async fn a_session_shows_its_own_beside_it_and_all_beside_the_topic(pool: SqlitePool) {
        let store = Store::from(pool);
        let name = TopicName::parse("SBOM").unwrap();
        store.create_topic("work", &name, "").await.unwrap();
        let topic = store.topic("work", &name).await.unwrap().unwrap();
        for id in ["s1", "s2"] {
            let session = Session {
                id: id.to_owned(),
                topic_id: topic.id,
                title: id.to_owned(),
                directory: "/".to_owned(),
                model: None,
                reopen: false,
            };
            store.save_session(&session).await.unwrap();
        }
        store.record(&url(1), "s1").await.unwrap();
        store.record(&url(2), "s2").await.unwrap();
        let mut forge = MockForge::new();
        forge.expect_pull_requests().returning(|urls| {
            let read = urls.into_iter().map(|url| (url, open(None))).collect();
            Box::pin(async { read })
        });
        let (sender, mut glances) = mpsc::unbounded_channel();
        let mut backend = MockBackend::new();
        backend.expect_glance().returning(move |glance| {
            sender.send(glance).unwrap();
            Box::pin(async { Ok(()) })
        });
        let watch = Watch {
            store,
            backend: Arc::new(backend),
            forge: Arc::new(forge),
            session: "s1".to_owned(),
        };

        tokio::spawn(watch.run());

        let expected = Glance {
            session: "s1".to_owned(),
            line: Some("#1".to_owned()),
            topic: Some(("work · SBOM".to_owned(), Some("2 PRs".to_owned()))),
        };
        assert_eq!(glances.recv().await, Some(expected));
    }

    #[sqlx::test]
    async fn stops_when_there_is_nowhere_to_show_anything(pool: SqlitePool) {
        let watch = Watch {
            store: Store::from(pool),
            backend: Arc::new(Detached),
            forge: Arc::new(MockForge::new()),
            session: "s1".to_owned(),
        };

        let stopped = tokio::time::timeout(Duration::from_secs(5), watch.run()).await;

        assert_eq!(stopped, Ok(()));
    }
}
