//! What the user sees of pull requests without asking: a short list under each session, and a
//! summary under its topic. Each session keeps its own up to date for as long as its server runs, sees
//! that it has a name, and takes its report back when it works again.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::backend::{Backend, BackendError, Glance, Group, Health, Item, SessionState, Summary};
use crate::caller::Caller;
use crate::forge::{Checks, Forge, PullRequest, PullRequestState, Review};
use crate::pull_request::PullRequestUrl;
use crate::store::{Opened, Store, StoreError};

/// How long a pull request opened by the session takes to appear.
const POLL: Duration = Duration::from_secs(10);
const REFRESH: Duration = Duration::from_secs(60);

/// What fits in a narrow side bar, once the backend has made it an item of a list.
const MAX_CHARS: usize = 20;
/// How many lines a session takes at most.
const MAX_LINES: usize = 5;

/// `None` for a pull request that is over.
fn health(read: Option<&PullRequest>) -> Option<Health> {
    let Some(read) = read else {
        return Some(Health::Unknown);
    };
    match read.state {
        PullRequestState::Merged | PullRequestState::Closed => return None,
        PullRequestState::Unknown => return Some(Health::Unknown),
        PullRequestState::Draft => return Some(Health::Draft),
        PullRequestState::Open => {}
    }
    Some(match read.checks {
        _ if read.conflicts == Some(true) => Health::Failing,
        Some(Checks::Failing) => Health::Failing,
        _ if read.review == Some(Review::ChangesRequested) => Health::Waiting,
        Some(Checks::Pending) => Health::Waiting,
        Some(Checks::Passing) => Health::Passing,
        None => Health::Unknown,
    })
}

fn is_merged(read: &PullRequest) -> bool {
    read.state == PullRequestState::Merged
}

pub type Read = HashMap<PullRequestUrl, PullRequest>;

/// The open ones, what presses the most first.
pub fn open<'a>(urls: &'a [PullRequestUrl], read: &Read) -> Vec<(Health, &'a PullRequestUrl)> {
    let mut open: Vec<_> = urls
        .iter()
        .filter_map(|url| Some((health(read.get(url))?, url)))
        .collect();
    open.sort_by_key(|(health, _)| *health);
    open
}

/// `api#14` for each, and `+3` for those left out.
fn of_session(urls: &[PullRequestUrl], read: &Read) -> Vec<Item> {
    let open = open(urls, read);
    let shown = if open.len() > MAX_LINES {
        MAX_LINES - 1
    } else {
        open.len()
    };
    let mut items: Vec<_> = open[..shown]
        .iter()
        .map(|(health, url)| Item {
            text: name(url),
            health: *health,
        })
        .collect();
    if open.len() > shown {
        items.push(Item {
            text: format!("+{}", open.len() - shown),
            health: Health::Unknown,
        });
    }
    items
}

/// Cuts the name of the project when there is no room, never the number.
fn name(url: &PullRequestUrl) -> String {
    let (project, number) = url.project_and_number();
    let end = format!("#{number}");
    let room = MAX_CHARS.saturating_sub(end.chars().count());
    if project.chars().count() <= room {
        return format!("{project}{end}");
    }
    let start: String = project.chars().take(room.saturating_sub(1)).collect();
    format!("{start}…{end}")
}

fn of_topic(urls: &[PullRequestUrl], read: &Read) -> Option<Summary> {
    let open = open(urls, read);
    let count = |wanted| open.iter().filter(|(health, _)| *health == wanted).count();
    (!open.is_empty()).then(|| Summary {
        open: open.len(),
        failing: count(Health::Failing),
        waiting: count(Health::Waiting),
    })
}

#[derive(Debug, thiserror::Error)]
enum Unchecked {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Backend(#[from] BackendError),
}

/// The pull requests to show, and where.
#[derive(Debug, Default, PartialEq, Eq)]
struct Shown {
    session: Vec<PullRequestUrl>,
    topic: Option<(Group, Vec<PullRequestUrl>)>,
}

pub struct Watch<B, F> {
    pub store: Store,
    pub backend: Arc<B>,
    pub forge: Arc<F>,
    pub caller: Arc<Caller>,
}

pub fn urls(opened: &[Opened]) -> Vec<PullRequestUrl> {
    opened
        .iter()
        .filter_map(|opened| PullRequestUrl::parse(&opened.url).ok())
        .collect()
}

impl<B: Backend, F: Forge> Watch<B, F> {
    /// Runs until the backend turns out to display no session.
    pub async fn run(self) {
        let mut known = Read::new();
        let mut last = Shown::default();
        let mut read_at = None::<Instant>;
        let mut waiting = None;
        let mut named = false;
        let mut displays = true;
        let mut followed = None;
        let mut settled = None;
        loop {
            self.caller.follow(&*self.backend).await;
            let Some(session) = self.caller.session() else {
                return;
            };
            if followed.as_ref() != Some(&session) {
                named = false;
                read_at = None;
                waiting = None;
                settled = None;
                followed = Some(session.clone());
            }
            if !named {
                match self.name(&session).await {
                    Ok(has_name) => named = has_name,
                    Err(BackendError::Unsupported) => return,
                    Err(error) => tracing::debug!(%error, "session not named"),
                }
            }
            if let Err(error) = self.withdraw_report(&session, &mut settled).await {
                tracing::debug!(%error, "report not checked");
            }
            if !displays {
                tokio::time::sleep(POLL).await;
                continue;
            }
            match self.shown(&session).await {
                Ok(shown) => {
                    let due = read_at.is_none_or(|at| at.elapsed() >= REFRESH);
                    if due || shown != last {
                        waiting = Some(self.read(&session, &shown, &mut known).await);
                        last = shown;
                        read_at = Some(Instant::now());
                    }
                }
                Err(error) => tracing::debug!(%error, "pull requests not listed"),
            }
            // A session is not displayed yet while it starts, so its lines wait for the next turn.
            if let Some(glance) = &waiting {
                match self.backend.glance(glance.clone()).await {
                    Ok(()) => waiting = None,
                    Err(BackendError::Unsupported) => displays = false,
                    Err(error) => tracing::debug!(%error, "pull requests not shown"),
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Whether the session has a name. It may take a few turns: the agent finds its own from what the
    /// user asks.
    async fn name(&self, session: &str) -> Result<bool, BackendError> {
        let title = match self.store.session(session).await {
            Ok(session) => session.map(|session| session.title),
            Err(error) => {
                tracing::debug!(%error, "title not read");
                return Ok(false);
            }
        };
        self.backend.name(session.to_owned(), title).await
    }

    /// Takes the report of a session back once it works again. It is made in the middle of a turn, so
    /// only work that follows a rest counts: `settled` is the report the session last rested on.
    async fn withdraw_report(
        &self,
        session: &str,
        settled: &mut Option<String>,
    ) -> Result<(), Unchecked> {
        let known = self.store.session(session).await?;
        let Some(report) = known.and_then(|session| session.report) else {
            return Ok(());
        };
        let states = self.backend.states(vec![session.to_owned()]).await?;
        match states.get(session) {
            Some(SessionState::Waiting) => *settled = Some(report),
            Some(SessionState::Working | SessionState::NeedsUser)
                if settled.as_ref() == Some(&report) =>
            {
                self.store.withdraw_report(session, &report).await?;
                *settled = None;
                tracing::info!(session, "session at work again, no longer done");
            }
            _ => {}
        }
        Ok(())
    }

    async fn shown(&self, session: &str) -> Result<Shown, StoreError> {
        let own = urls(&self.store.pull_requests_of_session(session).await?);
        let topic = match self.store.topic_of(session).await? {
            Some(topic) => {
                let opened = self.store.pull_requests(&topic).await?;
                Some((topic.group(), urls(&opened)))
            }
            None => None,
        };
        Ok(Shown {
            session: own,
            topic,
        })
    }

    /// `known` keeps what was read last. A long-lived topic does not ask again for all it merged, and
    /// conflicts the forge has yet to work out are taken as they were.
    async fn read(&self, session: &str, shown: &Shown, known: &mut Read) -> Glance {
        let of_topic_urls = shown.topic.iter().flat_map(|(_, urls)| urls);
        let wanted: HashSet<_> = shown.session.iter().chain(of_topic_urls).collect();
        let wanted: Vec<_> = wanted
            .into_iter()
            .filter(|url| !known.get(url).is_some_and(is_merged))
            .cloned()
            .collect();
        let mut read = if wanted.is_empty() {
            Read::new()
        } else {
            self.forge.pull_requests(wanted).await
        };
        for (url, pull_request) in &mut read {
            if pull_request.conflicts.is_none() {
                pull_request.conflicts = known.get(url).and_then(|known| known.conflicts);
            }
            known.insert(url.clone(), pull_request.clone());
        }
        let merged = known.iter().filter(|(_, known)| is_merged(known));
        read.extend(merged.map(|(url, merged)| (url.clone(), merged.clone())));
        Glance {
            session: session.to_owned(),
            pull_requests: of_session(&shown.session, &read),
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
    use crate::backend::AgentKind;
    use crate::backend::{Detached, MockBackend};
    use crate::forge::MockForge;
    use crate::pull_request::testing::url;
    use crate::store::{Changes, Session};
    use crate::topic::TopicName;

    fn opened(checks: Option<Checks>) -> PullRequest {
        PullRequest {
            title: String::new(),
            state: PullRequestState::Open,
            checks,
            review: None,
            conflicts: Some(false),
        }
    }

    fn merged() -> PullRequest {
        PullRequest {
            state: PullRequestState::Merged,
            ..opened(None)
        }
    }

    fn shown(read: Vec<PullRequest>) -> (Vec<Item>, Option<Summary>) {
        let urls: Vec<_> = (1..=read.len()).map(url).collect();
        let read = urls.iter().cloned().zip(read).collect();
        (of_session(&urls, &read), of_topic(&urls, &read))
    }

    fn caller(session: &str) -> Arc<Caller> {
        Arc::new(Caller::new(Some(session.to_owned()), "/".to_owned()))
    }

    fn item(text: &str, health: Health) -> Item {
        Item {
            text: text.to_owned(),
            health,
        }
    }

    #[test]
    fn what_presses_the_most_comes_first() {
        let (session, topic) = shown(vec![
            opened(Some(Checks::Passing)),
            opened(Some(Checks::Pending)),
            opened(Some(Checks::Failing)),
        ]);

        assert_eq!(
            session,
            [
                item("r#3", Health::Failing),
                item("r#2", Health::Waiting),
                item("r#1", Health::Passing),
            ]
        );
        assert_eq!(
            topic,
            Some(Summary {
                open: 3,
                failing: 1,
                waiting: 1,
            })
        );
    }

    #[test]
    fn a_draft_comes_last_and_only_counts_as_open() {
        let draft = PullRequest {
            state: PullRequestState::Draft,
            ..opened(Some(Checks::Failing))
        };

        let (session, topic) = shown(vec![draft, opened(Some(Checks::Passing))]);

        assert_eq!(
            session,
            [item("r#2", Health::Passing), item("r#1", Health::Draft)]
        );
        assert_eq!(
            topic,
            Some(Summary {
                open: 2,
                failing: 0,
                waiting: 0,
            })
        );
    }

    #[test]
    fn passing_checks_do_not_hide_what_holds_a_pull_request() {
        let conflicting = PullRequest {
            conflicts: Some(true),
            ..opened(Some(Checks::Passing))
        };
        let disputed = PullRequest {
            review: Some(Review::ChangesRequested),
            ..opened(Some(Checks::Passing))
        };

        let health = [conflicting, disputed].map(|read| health(Some(&read)));

        assert_eq!(health, [Some(Health::Failing), Some(Health::Waiting)]);
    }

    #[test]
    fn a_long_list_says_how_many_it_leaves_out() {
        let cases = [(5, "r#5"), (6, "+2"), (30, "+26")];
        for (count, last) in cases {
            let (session, _) = shown(vec![opened(None); count]);

            assert_eq!(session.len(), MAX_LINES, "{count}");
            assert_eq!(session[MAX_LINES - 1].text, last, "{count}");
        }
    }

    #[test]
    fn a_long_project_name_leaves_room_for_the_number() {
        let url = PullRequestUrl::parse(
            "https://gitlab.com/g/a-rather-long-project/-/merge_requests/288",
        )
        .unwrap();

        let name = name(&url);

        assert_eq!(name, "a-rather-long-p…#288");
        assert_eq!(name.chars().count(), MAX_CHARS);
    }

    #[test]
    fn nothing_is_said_of_what_is_over() {
        let shown = shown(vec![merged(), merged()]);

        assert_eq!(shown, (Vec::new(), None));
    }

    #[test]
    fn one_that_cannot_be_read_is_not_hidden() {
        let items = of_session(&[url(1)], &Read::new());

        assert_eq!(items, [item("r#1", Health::Unknown)]);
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
                agent: AgentKind::ClaudeCode,
                opened_by: None,
                auto_close: false,
                report: None,
            };
            store.save_session(&session).await.unwrap();
        }
        store.record(&url(1), "s1").await.unwrap();
        store.record(&url(2), "s2").await.unwrap();
        let mut forge = MockForge::new();
        forge.expect_pull_requests().returning(|urls| {
            let read = urls.into_iter().map(|url| (url, opened(None))).collect();
            Box::pin(async { read })
        });
        let (sender, mut glances) = mpsc::unbounded_channel();
        let mut backend = MockBackend::new();
        // The conversation the user resumed, in an agent that started with another.
        backend
            .expect_current()
            .returning(|| Box::pin(async { Ok(Some("s1".to_owned())) }));
        backend
            .expect_name()
            .returning(|_, _| Box::pin(async { Ok(true) }));
        backend.expect_glance().returning(move |glance| {
            sender.send(glance).unwrap();
            Box::pin(async { Ok(()) })
        });
        let watch = Watch {
            store,
            backend: Arc::new(backend),
            forge: Arc::new(forge),
            caller: caller("started"),
        };

        tokio::spawn(watch.run());

        let expected = Glance {
            session: "s1".to_owned(),
            pull_requests: vec![item("r#1", Health::Unknown)],
            topic: Some((
                Group {
                    scope: "work".to_owned(),
                    name: "SBOM".to_owned(),
                },
                Some(Summary {
                    open: 2,
                    failing: 0,
                    waiting: 0,
                }),
            )),
        };
        assert_eq!(glances.recv().await, Some(expected));
    }

    #[sqlx::test]
    async fn a_running_server_takes_the_new_name_of_its_topic(pool: SqlitePool) {
        let store = Store::from(pool);
        let name = TopicName::parse("SBOM").unwrap();
        store.create_topic("", &name, "").await.unwrap();
        let topic = store.topic("", &name).await.unwrap().unwrap();
        let session = Session {
            id: "s1".to_owned(),
            topic_id: topic.id,
            agent: AgentKind::ClaudeCode,
            opened_by: None,
            auto_close: false,
            report: None,
            title: "shared CI".to_owned(),
            directory: "/".to_owned(),
            model: None,
            reopen: false,
        };
        store.save_session(&session).await.unwrap();
        let watch = Watch {
            store: store.clone(),
            backend: Arc::new(Detached),
            forge: Arc::new(MockForge::new()),
            caller: caller("s1"),
        };
        let before = watch.shown("s1").await.unwrap();
        let changes = Changes {
            name: Some(TopicName::parse("Supply chain").unwrap()),
            ..Changes::default()
        };
        store.update_topic(&topic, &changes).await.unwrap();

        let after = watch.shown("s1").await.unwrap();

        assert_ne!(after, before);
        assert_eq!(after.topic.unwrap().0.name, "Supply chain");
    }

    #[sqlx::test]
    async fn a_session_is_named_after_its_title_until_it_has_a_name(pool: SqlitePool) {
        let store = Store::from(pool);
        let name = TopicName::parse("SBOM").unwrap();
        store.create_topic("", &name, "").await.unwrap();
        let topic = store.topic("", &name).await.unwrap().unwrap();
        let session = Session {
            id: "s1".to_owned(),
            topic_id: topic.id,
            agent: AgentKind::ClaudeCode,
            opened_by: None,
            auto_close: false,
            report: None,
            title: "shared CI".to_owned(),
            directory: "/".to_owned(),
            model: None,
            reopen: false,
        };
        store.save_session(&session).await.unwrap();
        let mut backend = MockBackend::new();
        backend
            .expect_name()
            .withf(|session, title| session == "s1" && title.as_deref() == Some("shared CI"))
            .times(1)
            .returning(|_, _| Box::pin(async { Ok(true) }));
        let watch = Watch {
            store,
            backend: Arc::new(backend),
            forge: Arc::new(MockForge::new()),
            caller: caller("s1"),
        };

        let named = watch.name("s1").await;

        assert_eq!(named, Ok(true));
    }

    #[sqlx::test]
    async fn conflicts_stay_until_the_forge_says_otherwise(pool: SqlitePool) {
        let mut answers = [Some(true), None, Some(false)].into_iter();
        let mut forge = MockForge::new();
        forge.expect_pull_requests().returning(move |urls| {
            let read = PullRequest {
                conflicts: answers.next().unwrap(),
                ..opened(Some(Checks::Passing))
            };
            Box::pin(async move { urls.into_iter().map(|url| (url, read.clone())).collect() })
        });
        let watch = Watch {
            store: Store::from(pool),
            backend: Arc::new(Detached),
            forge: Arc::new(forge),
            caller: caller("s1"),
        };
        let shown = Shown {
            session: vec![url(1)],
            topic: None,
        };
        let mut known = Read::new();

        let mut health = Vec::new();
        for _ in 0..3 {
            let glance = watch.read("s1", &shown, &mut known).await;
            health.push(glance.pull_requests[0].health);
        }

        assert_eq!(health, [Health::Failing, Health::Failing, Health::Passing]);
    }

    #[sqlx::test]
    async fn follows_the_session_even_where_no_pull_request_can_be_shown(pool: SqlitePool) {
        let (sender, mut refused) = mpsc::unbounded_channel();
        let mut backend = MockBackend::new();
        backend
            .expect_current()
            .returning(|| Box::pin(async { Ok(None) }));
        backend
            .expect_name()
            .returning(|_, _| Box::pin(async { Ok(true) }));
        backend.expect_glance().returning(move |_| {
            sender.send(()).unwrap();
            Box::pin(async { Err(BackendError::Unsupported) })
        });
        let watch = Watch {
            store: Store::from(pool),
            backend: Arc::new(backend),
            forge: Arc::new(MockForge::new()),
            caller: caller("s1"),
        };

        let running = tokio::spawn(watch.run());

        refused.recv().await.unwrap();
        let stopped = tokio::time::timeout(Duration::from_millis(200), running).await;
        assert!(stopped.is_err());
    }

    #[sqlx::test]
    async fn stops_when_there_is_nowhere_to_show_anything(pool: SqlitePool) {
        let watch = Watch {
            store: Store::from(pool),
            backend: Arc::new(Detached),
            forge: Arc::new(MockForge::new()),
            caller: caller("s1"),
        };

        let stopped = tokio::time::timeout(Duration::from_secs(5), watch.run()).await;

        assert_eq!(stopped, Ok(()));
    }

    /// What is left of the report of `s1` after its server saw it go through `states`.
    async fn report_after(pool: SqlitePool, states: Vec<SessionState>) -> Option<String> {
        let store = Store::from(pool);
        let name = TopicName::parse("SBOM").unwrap();
        store.create_topic("", &name, "").await.unwrap();
        let session = Session {
            id: "s1".to_owned(),
            topic_id: store.topic("", &name).await.unwrap().unwrap().id,
            title: "deployment".to_owned(),
            directory: "/".to_owned(),
            model: None,
            reopen: false,
            agent: AgentKind::ClaudeCode,
            opened_by: None,
            auto_close: false,
            report: Some("deployed".to_owned()),
        };
        store.save_session(&session).await.unwrap();
        let mut backend = MockBackend::new();
        let looks = states.len();
        let mut left = states.into_iter();
        backend.expect_states().returning(move |_| {
            let states = HashMap::from([("s1".to_owned(), left.next().unwrap())]);
            Box::pin(async { Ok(states) })
        });
        let watch = Watch {
            store: store.clone(),
            backend: Arc::new(backend),
            forge: Arc::new(MockForge::new()),
            caller: caller("s1"),
        };
        let mut settled = None;
        for _ in 0..looks {
            watch.withdraw_report("s1", &mut settled).await.unwrap();
        }
        store.session("s1").await.unwrap().unwrap().report
    }

    #[sqlx::test]
    async fn a_session_at_work_again_is_no_longer_done(pool: SqlitePool) {
        let states = vec![
            SessionState::Working,
            SessionState::Waiting,
            SessionState::Working,
        ];

        let report = report_after(pool, states).await;

        assert_eq!(report, None);
    }

    #[sqlx::test]
    async fn the_turn_that_makes_a_report_does_not_take_it_back(pool: SqlitePool) {
        let states = vec![SessionState::Working, SessionState::Waiting];

        let report = report_after(pool, states).await;

        assert_eq!(report.as_deref(), Some("deployed"));
    }
}
