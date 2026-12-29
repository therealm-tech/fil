//! The seam between topics and whatever displays the sessions. Nothing a backend names (a tab, a
//! pane, an id or an error message of its own) crosses it: agents only ever read what this module
//! defines.

use std::collections::HashMap;
use std::future::{Future, ready};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod herdr;
pub mod herdr_core;
mod input;
mod title;

/// The program a session runs, which alone can reopen it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
    Pi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Open, and the agent is on a turn.
    Working,
    /// Open, its turn over: the next message is the user's.
    Waiting,
    /// Open, and stopped on a question or an approval only the user can answer.
    NeedsUser,
    /// Not open anywhere.
    Closed,
    /// Nothing tells whether the session is open.
    Unknown,
}

/// A topic, as sessions are grouped by it. Two scopes may each have one of the same name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Empty outside every scope.
    pub scope: String,
    pub name: String,
}

/// A session the backend displays, whether fil opened it or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSession {
    pub id: String,
    pub agent: AgentKind,
    /// What the user reads on it, when it says anything.
    pub title: Option<String>,
    pub directory: String,
    pub state: SessionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    New,
    Resume,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub session: String,
    pub agent: AgentKind,
    /// The sessions of one topic are displayed together.
    pub topic: Option<Group>,
    pub title: String,
    pub directory: String,
    pub model: Option<String>,
    pub start: Start,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    Ready,
    /// The agent asks the user something before it starts, such as whether to trust the directory.
    NeedsUser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    WithTopic,
    /// The backend does not display the session, so there was nothing to move.
    NotDisplayed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renamed {
    Shown,
    /// Nothing on display had the former name, such as when the user gave one of their own.
    NotDisplayed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Delivered,
    /// Nothing was sent: the user is writing there.
    UserWriting,
}

/// How a pull request is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Health {
    /// Its checks fail, or it conflicts with its base.
    Failing,
    /// Its checks run, or a review asks for changes.
    Waiting,
    /// Nothing says how it is doing.
    Unknown,
    Passing,
    /// Its author still works on it, whatever its checks say.
    Draft,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub text: String,
    pub health: Health,
}

/// How many pull requests of a topic are open, failing and waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub open: usize,
    pub failing: usize,
    pub waiting: usize,
}

/// What the user sees at a glance. What is left out is removed from where it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glance {
    pub session: String,
    /// The pull requests to list under the session, at most five.
    pub pull_requests: Vec<Item>,
    /// The topic of the session, and what to say under it.
    pub topic: Option<(Group, Option<Summary>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error(
        "fil is not set up to see, open or close sessions: the user picks what displays them with FIL_BACKEND"
    )]
    Unsupported,
    #[error("what displays the sessions does not answer: ask the user whether it is running")]
    Unavailable,
    #[error("what displays the sessions refused the operation: fil's logs say why")]
    Failed,
}

type Outcome<T> = Result<T, BackendError>;

#[cfg_attr(test, mockall::automock)]
pub trait Backend: Send + Sync {
    /// The state of each of `sessions`; one it leaves out is unknown.
    fn states(
        &self,
        sessions: Vec<String>,
    ) -> impl Future<Output = Outcome<HashMap<String, SessionState>>> + Send;

    /// The session this process serves, when the backend can tell. An agent changes session without
    /// restarting its servers, when the user resumes a conversation or clears it.
    fn current(&self) -> impl Future<Output = Outcome<Option<String>>> + Send;

    /// Every session on display.
    fn sessions(&self) -> impl Future<Output = Outcome<Vec<OpenSession>>> + Send;

    /// Opens a session without taking the user's focus.
    fn open(&self, launch: Launch) -> impl Future<Output = Outcome<Opened>> + Send;

    /// Moves a session next to the others of `topic`, without interrupting it. The user's focus
    /// follows only a session they are looking at.
    fn place(
        &self,
        session: String,
        topic: Group,
        title: String,
    ) -> impl Future<Output = Outcome<Placed>> + Send;

    /// Has what displays `topic`, and its `sessions`, follow it to its new name. A name the user gave
    /// there stays.
    fn rename(
        &self,
        topic: Group,
        name: String,
        sessions: Vec<String>,
    ) -> impl Future<Output = Outcome<Renamed>> + Send;

    /// Moves a session that is with the others of `topic` to a place of its own, without interrupting
    /// it. The user's focus follows only a session they are looking at. Whether the backend displays
    /// the session, and decides where.
    fn set_apart(
        &self,
        session: String,
        topic: Group,
        title: String,
    ) -> impl Future<Output = Outcome<bool>> + Send;

    /// Names a session after `title`, or else what its agent says it works on, unless the user reads
    /// a name on it already. Whether it has one in the end.
    fn name(
        &self,
        session: String,
        title: Option<String>,
    ) -> impl Future<Output = Outcome<bool>> + Send;

    /// Returns once the agent's turn is over, however long that takes.
    fn settled(&self, session: String) -> impl Future<Output = Outcome<()>> + Send;

    /// Adds a message to an open session without touching what the user is writing there. A busy
    /// agent takes it in as soon as it can.
    fn tell(&self, session: String, message: String) -> impl Future<Output = Outcome<Told>> + Send;

    /// Gives a message to a session whose turn is over, and returns once the agent works on it.
    fn send(&self, session: String, message: String) -> impl Future<Output = Outcome<()>> + Send;

    /// Shows the pull requests of a session and of its topic. They go away by themselves when not shown again
    /// within a few minutes, rather than lie about a session whose server is gone.
    fn glance(&self, glance: Glance) -> impl Future<Output = Outcome<()>> + Send;

    /// Closes a session, and nothing displayed beside it.
    fn close(&self, session: String) -> impl Future<Output = Outcome<()>> + Send;
}

/// The backend of an installation that displays sessions nowhere.
pub struct Detached;

impl Backend for Detached {
    fn current(&self) -> impl Future<Output = Outcome<Option<String>>> + Send {
        ready(Ok(None))
    }

    fn states(
        &self,
        _sessions: Vec<String>,
    ) -> impl Future<Output = Outcome<HashMap<String, SessionState>>> + Send {
        ready(Ok(HashMap::new()))
    }

    fn sessions(&self) -> impl Future<Output = Outcome<Vec<OpenSession>>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    fn open(&self, _launch: Launch) -> impl Future<Output = Outcome<Opened>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    fn place(
        &self,
        _session: String,
        _topic: Group,
        _title: String,
    ) -> impl Future<Output = Outcome<Placed>> + Send {
        ready(Ok(Placed::NotDisplayed))
    }

    fn rename(
        &self,
        _topic: Group,
        _name: String,
        _sessions: Vec<String>,
    ) -> impl Future<Output = Outcome<Renamed>> + Send {
        ready(Ok(Renamed::NotDisplayed))
    }

    fn set_apart(
        &self,
        _session: String,
        _topic: Group,
        _title: String,
    ) -> impl Future<Output = Outcome<bool>> + Send {
        ready(Ok(false))
    }

    fn name(
        &self,
        _session: String,
        _title: Option<String>,
    ) -> impl Future<Output = Outcome<bool>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    fn settled(&self, _session: String) -> impl Future<Output = Outcome<()>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    fn tell(
        &self,
        _session: String,
        _message: String,
    ) -> impl Future<Output = Outcome<Told>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    fn send(&self, _session: String, _message: String) -> impl Future<Output = Outcome<()>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    fn glance(&self, _glance: Glance) -> impl Future<Output = Outcome<()>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    fn close(&self, _session: String) -> impl Future<Output = Outcome<()>> + Send {
        ready(Err(BackendError::Unsupported))
    }
}
