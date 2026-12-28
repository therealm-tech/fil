use std::sync::{Mutex, OnceLock, PoisonError};

use crate::backend::{AgentKind, Backend};

/// The session on the other end of the connection.
pub struct Caller {
    /// The one the agent started with, then the last one the backend knew of.
    session: Mutex<Option<String>>,
    agent: OnceLock<AgentKind>,
    pub directory: String,
}

impl Caller {
    pub fn new(session: Option<String>, directory: String) -> Self {
        Self {
            session: Mutex::new(session),
            agent: OnceLock::new(),
            directory,
        }
    }

    /// The agent on the other end, when it is one fil can open.
    pub fn agent(&self) -> Option<AgentKind> {
        self.agent.get().copied()
    }

    /// Takes the name an agent gives itself as an MCP client.
    pub fn introduce(&self, client: &str) {
        let agent = match client {
            "claude-code" => AgentKind::ClaudeCode,
            "pi" => AgentKind::Pi,
            _ => return,
        };
        if self.agent.set(agent).is_ok() {
            tracing::debug!(client, ?agent, "calling agent known");
        }
    }

    pub fn session(&self) -> Option<String> {
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Catches up with the session the agent is in by now.
    pub async fn follow(&self, backend: &impl Backend) {
        match backend.current().await {
            Ok(Some(session)) => {
                let mut known = self.session.lock().unwrap_or_else(PoisonError::into_inner);
                if known.as_ref() != Some(&session) {
                    tracing::info!(from = ?known, to = %session, "session changed");
                    *known = Some(session);
                }
            }
            Ok(None) => {}
            Err(error) => tracing::debug!(%error, "current session not read"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{BackendError, MockBackend};

    #[test]
    fn knows_an_agent_by_the_name_of_its_client() {
        let cases = [
            ("claude-code", Some(AgentKind::ClaudeCode)),
            ("pi", Some(AgentKind::Pi)),
            ("opencode", None),
        ];
        for (client, expected) in cases {
            let caller = Caller::new(None, "/".to_owned());

            caller.introduce(client);

            assert_eq!(caller.agent(), expected, "{client}");
        }
    }

    #[tokio::test]
    async fn follows_the_session_the_backend_tells() {
        let cases = [
            (Ok(Some("resumed".to_owned())), "resumed"),
            (Ok(None), "started"),
            (Err(BackendError::Unavailable), "started"),
        ];
        for (current, expected) in cases {
            let mut backend = MockBackend::new();
            let answer = current.clone();
            backend.expect_current().returning(move || {
                let answer = answer.clone();
                Box::pin(async { answer })
            });
            let caller = Caller::new(Some("started".to_owned()), "/".to_owned());

            caller.follow(&backend).await;

            assert_eq!(caller.session().as_deref(), Some(expected), "{current:?}");
        }
    }
}
