//! The seam between topics and whatever displays the sessions. Nothing a backend names (a tab, a
//! pane, an id of its own) crosses it: agents only ever read what this module defines.

use std::collections::HashMap;
use std::future::Future;

use schemars::JsonSchema;
use serde::Serialize;

#[expect(
    dead_code,
    reason = "`Detached` knows no state, and no other backend is built in"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Open, and the agent is on a turn.
    Working,
    /// Open, and waiting for the user.
    Waiting,
    /// Not open anywhere.
    Closed,
    /// Nothing tells whether the session is open.
    Unknown,
}

#[derive(Debug, thiserror::Error)]
#[error("could not read which sessions are open: {0}")]
pub struct BackendError(pub String);

#[cfg_attr(test, mockall::automock)]
pub trait Backend: Send + Sync {
    /// The state of each of `sessions`; one it leaves out is unknown.
    fn states(
        &self,
        sessions: Vec<String>,
    ) -> impl Future<Output = Result<HashMap<String, SessionState>, BackendError>> + Send;
}

/// The backend of an installation that displays sessions nowhere.
pub struct Detached;

impl Backend for Detached {
    fn states(
        &self,
        _sessions: Vec<String>,
    ) -> impl Future<Output = Result<HashMap<String, SessionState>, BackendError>> + Send {
        std::future::ready(Ok(HashMap::new()))
    }
}
