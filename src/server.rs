use std::sync::Arc;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{Json, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::backend::{Backend, BackendError, SessionState};
use crate::store::{Session, Store, StoreError, Topic};
use crate::topic::{InvalidName, TopicName};

const INSTRUCTIONS: &str = "\
fil groups the user's agent sessions by topic. A topic is any name the user gives to what they are \
working on: a whole project, or an effort across several repositories. A session belongs to at most \
one topic, and starts with none.

Read topics freely. Create a topic or assign a session only when the user asks for it. When this \
session has no topic and the conversation has taken shape, suggest one in a single line, an \
existing one if it fits, and let the user decide.";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateParams {
    /// Short name the user will call the topic by.
    name: String,
    /// What the topic is meant to achieve, in one or two sentences.
    goal: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShowParams {
    /// The topic to show. Leave out for the topic of this session.
    #[serde(default)]
    topic: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AssignParams {
    /// The topic the session goes to, replacing the one it had.
    topic: String,
    /// What the session works on, in a few words. Required the first time a session is assigned.
    #[serde(default)]
    title: Option<String>,
    /// The id of another session, as `topic_show` gives it. Leave out for this session.
    #[serde(default)]
    session: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct TopicList {
    /// The topic of this session, if it has one.
    current: Option<String>,
    topics: Vec<TopicEntry>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct TopicEntry {
    name: String,
    goal: String,
    /// How many sessions the topic has.
    sessions: i64,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct TopicView {
    name: String,
    goal: String,
    sessions: Vec<SessionView>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct SessionView {
    id: String,
    title: String,
    /// The directory the session started in.
    directory: String,
    state: SessionState,
    /// Whether it is this session.
    current: bool,
}

/// Why a call is refused, worded for the agent to correct it.
#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error(transparent)]
    Name(#[from] InvalidName),
    #[error("no topic is called `{name}`. {}", known(.topics))]
    NoSuchTopic {
        name: TopicName,
        topics: Vec<String>,
    },
    #[error("this session has no topic: name the one to show. {}", known(.0))]
    NoCurrentTopic(Vec<String>),
    #[error("no session has the id `{0}`: `topic_show` gives the ids of a topic's sessions")]
    NoSuchSession(String),
    #[error("this session is new to fil: give a `title` saying what it works on")]
    NoTitle,
    #[error("the agent did not say which session this is, so it cannot be assigned")]
    AnonymousCaller,
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Backend(#[from] BackendError),
}

fn known(topics: &[String]) -> String {
    if topics.is_empty() {
        "There is no topic yet: `topic_create` makes one".to_owned()
    } else {
        format!("The topics are: {}", topics.join(", "))
    }
}

/// The session on the other end of the connection.
pub struct Caller {
    pub session: Option<String>,
    pub directory: String,
}

pub struct TopicServer<B> {
    store: Store,
    backend: B,
    caller: Arc<Caller>,
}

#[tool_router]
impl<B: Backend + 'static> TopicServer<B> {
    pub fn new(store: Store, backend: B, caller: Caller) -> Self {
        Self {
            store,
            backend,
            caller: Arc::new(caller),
        }
    }

    #[tool(
        description = "Creates a topic. It starts without sessions: assign this one with `session_assign` if it belongs there.",
        annotations(
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn topic_create(
        &self,
        Parameters(params): Parameters<CreateParams>,
    ) -> Result<Json<TopicView>, String> {
        self.create(&params).await.map(Json).map_err(refused)
    }

    #[tool(
        description = "Lists every topic, and says which one this session belongs to.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn topic_list(&self) -> Result<Json<TopicList>, String> {
        self.list().await.map(Json).map_err(refused)
    }

    #[tool(
        description = "Shows a topic with its sessions: what each works on, where, and whether it is open.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn topic_show(
        &self,
        Parameters(params): Parameters<ShowParams>,
    ) -> Result<Json<TopicView>, String> {
        self.show(params.topic.as_deref())
            .await
            .map(Json)
            .map_err(refused)
    }

    #[tool(
        description = "Puts a session in an existing topic, this session by default, and returns the topic.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn session_assign(
        &self,
        Parameters(params): Parameters<AssignParams>,
    ) -> Result<Json<TopicView>, String> {
        self.assign(params).await.map(Json).map_err(refused)
    }
}

// `map_err` hands the error over by value.
#[allow(clippy::needless_pass_by_value)]
fn refused(refusal: Refusal) -> String {
    tracing::debug!(%refusal, "call refused");
    refusal.to_string()
}

impl<B: Backend> TopicServer<B> {
    async fn create(&self, params: &CreateParams) -> Result<TopicView, Refusal> {
        let name = TopicName::parse(&params.name)?;
        self.store.create_topic(&name, params.goal.trim()).await?;
        tracing::info!(topic = %name, "topic created");
        self.view(self.find(&name).await?).await
    }

    async fn list(&self) -> Result<TopicList, Refusal> {
        let topics = self.store.topics().await?;
        tracing::debug!(count = topics.len(), "topics listed");
        Ok(TopicList {
            current: self.current().await?.map(|topic| topic.name),
            topics: topics
                .into_iter()
                .map(|topic| TopicEntry {
                    name: topic.name,
                    goal: topic.goal,
                    sessions: topic.sessions,
                })
                .collect(),
        })
    }

    async fn show(&self, name: Option<&str>) -> Result<TopicView, Refusal> {
        let topic = match name {
            Some(name) => self.find(&TopicName::parse(name)?).await?,
            None => match self.current().await? {
                Some(topic) => topic,
                None => return Err(Refusal::NoCurrentTopic(self.names().await?)),
            },
        };
        self.view(topic).await
    }

    async fn assign(&self, params: AssignParams) -> Result<TopicView, Refusal> {
        let topic = self.find(&TopicName::parse(&params.topic)?).await?;
        let title = params
            .title
            .map(|title| title.trim().to_owned())
            .filter(|title| !title.is_empty());
        let caller = self.caller.session.as_deref();
        let id = params
            .session
            .as_deref()
            .or(caller)
            .ok_or(Refusal::AnonymousCaller)?;

        let session = match self.store.session(id).await? {
            Some(known) => Session {
                topic_id: topic.id,
                title: title.unwrap_or(known.title),
                ..known
            },
            None if Some(id) == caller => Session {
                id: id.to_owned(),
                topic_id: topic.id,
                title: title.ok_or(Refusal::NoTitle)?,
                directory: self.caller.directory.clone(),
            },
            None => return Err(Refusal::NoSuchSession(id.to_owned())),
        };
        self.store.save_session(&session).await?;
        tracing::info!(session = %session.id, topic = %topic.name, "session assigned");
        self.view(topic).await
    }

    async fn current(&self) -> Result<Option<Topic>, Refusal> {
        match &self.caller.session {
            Some(session) => Ok(self.store.topic_of(session).await?),
            None => Ok(None),
        }
    }

    async fn find(&self, name: &TopicName) -> Result<Topic, Refusal> {
        match self.store.topic(name).await? {
            Some(topic) => Ok(topic),
            None => Err(Refusal::NoSuchTopic {
                name: name.clone(),
                topics: self.names().await?,
            }),
        }
    }

    async fn names(&self) -> Result<Vec<String>, Refusal> {
        let topics = self.store.topics().await?;
        Ok(topics.into_iter().map(|topic| topic.name).collect())
    }

    async fn view(&self, topic: Topic) -> Result<TopicView, Refusal> {
        let sessions = self.store.sessions(&topic).await?;
        let ids = sessions.iter().map(|session| session.id.clone()).collect();
        let states = self.backend.states(ids).await?;
        tracing::debug!(topic = %topic.name, sessions = sessions.len(), open = states.len(), "topic read");
        Ok(TopicView {
            name: topic.name,
            goal: topic.goal,
            sessions: sessions
                .into_iter()
                .map(|session| SessionView {
                    state: states
                        .get(&session.id)
                        .copied()
                        .unwrap_or(SessionState::Unknown),
                    current: self.caller.session.as_ref() == Some(&session.id),
                    id: session.id,
                    title: session.title,
                    directory: session.directory,
                })
                .collect(),
        })
    }
}

// `tool_handler` generates an `async fn list_tools` that awaits nothing.
#[allow(clippy::unused_async_trait_impl)]
#[tool_handler]
impl<B: Backend + 'static> ServerHandler for TopicServer<B> {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("fil", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use sqlx::SqlitePool;

    use super::*;
    use crate::backend::{Detached, MockBackend};

    fn server(pool: &SqlitePool, session: &str) -> TopicServer<Detached> {
        with_backend(pool, session, Detached)
    }

    fn with_backend<B: Backend + 'static>(
        pool: &SqlitePool,
        session: &str,
        backend: B,
    ) -> TopicServer<B> {
        let caller = Caller {
            session: Some(session.to_owned()),
            directory: format!("/work/{session}"),
        };
        TopicServer::new(pool.clone().into(), backend, caller)
    }

    async fn topic(pool: &SqlitePool, name: &str) {
        let params = CreateParams {
            name: name.to_owned(),
            goal: format!("goal of {name}"),
        };
        server(pool, "setup").create(&params).await.unwrap();
    }

    fn to(topic: &str, title: Option<&str>, session: Option<&str>) -> AssignParams {
        AssignParams {
            topic: topic.to_owned(),
            title: title.map(ToOwned::to_owned),
            session: session.map(ToOwned::to_owned),
        }
    }

    async fn assigned(pool: &SqlitePool, session: &str, name: &str) {
        let params = to(name, Some(&format!("work of {session}")), None);
        server(pool, session).assign(params).await.unwrap();
    }

    #[sqlx::test]
    async fn assigns_the_calling_session_with_its_directory(pool: SqlitePool) {
        topic(&pool, "SBOM").await;

        let view = server(&pool, "s1")
            .assign(to("sbom", Some("shared CI"), None))
            .await
            .unwrap();

        assert_eq!(
            view.sessions,
            [SessionView {
                id: "s1".to_owned(),
                title: "shared CI".to_owned(),
                directory: "/work/s1".to_owned(),
                state: SessionState::Unknown,
                current: true,
            }]
        );
    }

    #[sqlx::test]
    async fn moves_another_session_and_keeps_its_title_and_directory(pool: SqlitePool) {
        topic(&pool, "SBOM").await;
        topic(&pool, "Docs").await;
        assigned(&pool, "s1", "SBOM").await;

        let view = server(&pool, "s2")
            .assign(to("Docs", None, Some("s1")))
            .await
            .unwrap();

        assert_eq!(view.sessions[0].title, "work of s1");
        assert_eq!(view.sessions[0].directory, "/work/s1");
        assert!(!view.sessions[0].current);
    }

    #[sqlx::test]
    async fn a_moved_session_leaves_its_former_topic(pool: SqlitePool) {
        topic(&pool, "SBOM").await;
        topic(&pool, "Docs").await;
        assigned(&pool, "s1", "SBOM").await;
        assigned(&pool, "s1", "Docs").await;

        let former = server(&pool, "s1").show(Some("SBOM")).await.unwrap();

        assert_eq!(former.sessions, []);
    }

    #[sqlx::test]
    async fn asks_for_a_title_the_first_time(pool: SqlitePool) {
        topic(&pool, "SBOM").await;

        let result = server(&pool, "s1")
            .assign(to("SBOM", Some(" "), None))
            .await;

        assert!(matches!(result, Err(Refusal::NoTitle)));
    }

    #[sqlx::test]
    async fn refuses_to_assign_a_session_it_never_saw(pool: SqlitePool) {
        topic(&pool, "SBOM").await;

        let result = server(&pool, "s1")
            .assign(to("SBOM", Some("ghost"), Some("s9")))
            .await;

        assert!(matches!(result, Err(Refusal::NoSuchSession(id)) if id == "s9"));
    }

    #[sqlx::test]
    async fn refuses_to_assign_a_caller_without_a_session_id(pool: SqlitePool) {
        topic(&pool, "SBOM").await;
        let caller = Caller {
            session: None,
            directory: "/work".to_owned(),
        };

        let result = TopicServer::new(pool.into(), Detached, caller)
            .assign(to("SBOM", Some("work"), None))
            .await;

        assert!(matches!(result, Err(Refusal::AnonymousCaller)));
    }

    #[sqlx::test]
    async fn an_unknown_topic_is_refused_with_the_existing_ones(pool: SqlitePool) {
        topic(&pool, "SBOM").await;
        topic(&pool, "Docs").await;

        let refusal = server(&pool, "s1").show(Some("SBOMs")).await.unwrap_err();

        assert_eq!(
            refusal.to_string(),
            "no topic is called `SBOMs`. The topics are: Docs, SBOM"
        );
    }

    #[sqlx::test]
    async fn shows_the_topic_of_the_calling_session_by_default(pool: SqlitePool) {
        topic(&pool, "SBOM").await;
        assigned(&pool, "s1", "SBOM").await;

        let view = server(&pool, "s1").show(None).await.unwrap();

        assert_eq!(view.name, "SBOM");
    }

    #[sqlx::test]
    async fn a_session_without_a_topic_has_none_to_show(pool: SqlitePool) {
        let result = server(&pool, "s1").show(None).await;

        assert!(matches!(result, Err(Refusal::NoCurrentTopic(_))));
    }

    #[sqlx::test]
    async fn lists_topics_with_their_session_count_and_the_current_one(pool: SqlitePool) {
        topic(&pool, "SBOM").await;
        topic(&pool, "Docs").await;
        assigned(&pool, "s1", "SBOM").await;
        assigned(&pool, "s2", "SBOM").await;

        let list = server(&pool, "s1").list().await.unwrap();

        assert_eq!(list.current.as_deref(), Some("SBOM"));
        let counts: Vec<_> = list
            .topics
            .iter()
            .map(|t| (t.name.as_str(), t.sessions))
            .collect();
        assert_eq!(counts, [("Docs", 0), ("SBOM", 2)]);
    }

    #[sqlx::test]
    async fn reports_the_state_the_backend_gives(pool: SqlitePool) {
        topic(&pool, "SBOM").await;
        assigned(&pool, "s1", "SBOM").await;
        assigned(&pool, "s2", "SBOM").await;
        let mut backend = MockBackend::new();
        backend.expect_states().returning(|_| {
            let states = HashMap::from([("s1".to_owned(), SessionState::Working)]);
            Box::pin(async { Ok(states) })
        });

        let view = with_backend(&pool, "s1", backend).show(None).await.unwrap();

        let states: Vec<_> = view.sessions.iter().map(|s| s.state).collect();
        assert_eq!(states, [SessionState::Working, SessionState::Unknown]);
    }

    #[sqlx::test]
    async fn a_refusal_reaches_the_client_as_a_tool_error(pool: SqlitePool) {
        let (client, server_side) = tokio::io::duplex(4096);
        let server = server(&pool, "s1");
        tokio::spawn(async move { server.serve(server_side).await.unwrap().waiting().await });
        let client = ().serve(client).await.unwrap();

        let result = client
            .call_tool(CallToolRequestParams::new("topic_show"))
            .await
            .unwrap();

        assert_eq!(result.is_error, Some(true));
        let text = serde_json::to_string(&result.content).unwrap();
        assert!(text.contains("this session has no topic"), "{text}");
    }
}
