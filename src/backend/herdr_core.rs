//! Displays sessions in the clients of [herdr-core](https://github.com/herdrdev/herdr-core), which
//! runs terminals and has no notion of a workspace or a tab. Its clients group terminals by labels:
//! fil gives those of a topic the same space, and each session a tab in it.

use std::collections::HashMap;
use std::future::{Future, ready};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

use self::connection::{Core, Process, Refusal};
use super::input::{self, Input, STASH, STASH_POLL, STASH_POLLS};
use super::title::{self, says_something};
use super::{
    AgentKind, Backend, BackendError, Glance, Group, Launch, OpenSession, Opened, Outcome, Placed,
    Renamed, SessionState, Start, Told,
};

mod connection;

/// The labels clients group terminals by, and those Ovis reads the names of the groups from.
const SPACE: &str = "herdr.space";
const TAB: &str = "herdr.tab";
const SPACE_NAME: &str = "ovis.workspace";
const TAB_NAME: &str = "ovis.tab";
/// The last turn the user looked at: without it, a client cannot tell that the first one is over.
const SEEN: &str = "herdr.seen";
const SESSION: &str = "fil.session";
const TOPIC: &str = "fil.topic";
const SCOPE: &str = "fil.scope";
/// Where the Herdr app keeps its own arrangement. It ignores the labels of what it has placed.
const APP_LAYOUT: &str = "herdr-app";

const START_POLL: Duration = Duration::from_millis(200);
const START_POLLS: usize = 300;
const WAIT_SECONDS: u32 = 3600;
/// Between two looks at a session that waits for the user, on which herdr-core does not wait.
const BLOCKED_POLL: Duration = Duration::from_secs(2);

#[derive(Debug, Deserialize)]
struct Terminals {
    terminals: Vec<Terminal>,
}

#[derive(Debug, Deserialize)]
struct Terminal {
    address: String,
    cwd: String,
    state: String,
    cols: u16,
    rows: u16,
    #[serde(default)]
    title: String,
    #[serde(default)]
    labels: HashMap<String, String>,
    status: Option<Status>,
    #[serde(default)]
    records: Option<HashMap<String, Status>>,
    foreground: Option<Foreground>,
}

#[derive(Debug, Deserialize)]
struct Status {
    state: String,
    #[serde(default)]
    app: String,
}

#[derive(Debug, Deserialize)]
struct Foreground {
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct Sent {
    started: Option<bool>,
}

#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    value: Value,
}

impl Terminal {
    fn label(&self, name: &str) -> Option<&str> {
        self.labels.get(name).map(String::as_str)
    }

    /// What the agent reports. A question it asks before it starts is a record of its own.
    fn status(&self) -> Option<&Status> {
        self.status.as_ref().or_else(|| {
            let mut records = self.records.iter().flat_map(HashMap::values);
            records.find(|record| record.state == "blocked")
        })
    }

    /// A label outlives the agent when it ran in a shell. The status does not.
    fn session(&self) -> Option<&str> {
        self.status()?;
        self.label(SESSION)
    }

    fn agent(&self) -> Option<AgentKind> {
        match self.status()?.app.as_str() {
            "claude-code" => Some(AgentKind::ClaudeCode),
            "pi" => Some(AgentKind::Pi),
            _ => None,
        }
    }

    fn session_state(&self) -> SessionState {
        match self.status().map(|status| status.state.as_str()) {
            Some("working") => SessionState::Working,
            Some("idle" | "done" | "error") => SessionState::Waiting,
            Some("blocked") => SessionState::NeedsUser,
            _ => SessionState::Unknown,
        }
    }

    /// Where the agent runs, which is not where the shell it was typed in started.
    fn directory(&self) -> &str {
        let foreground = self.foreground.as_ref();
        foreground
            .and_then(|program| program.cwd.as_deref())
            .unwrap_or(&self.cwd)
    }

    fn name(&self) -> Option<&str> {
        self.label(TAB_NAME).filter(|name| says_something(name))
    }

    fn task(&self) -> Option<&str> {
        let title = Some(self.title.as_str()).filter(|title| !title.is_empty())?;
        title::task(self.agent(), title, self.directory())
    }

    fn belongs_to(&self, topic: &Group) -> bool {
        self.label(TOPIC) == Some(&topic.name)
            && self.label(SCOPE).unwrap_or_default() == topic.scope
    }
}

pub struct HerdrCore<C> {
    core: C,
    terminal: Option<String>,
    /// Held from looking a space up to labelling a terminal with it: an agent assigns several
    /// sessions at once, and each would make a space for a new topic.
    grouping: Mutex<()>,
}

impl HerdrCore<Process> {
    /// `terminal` is the one this process runs in.
    pub fn new(terminal: Option<String>) -> Self {
        Self {
            terminal,
            ..Self::with(Process)
        }
    }
}

impl<C: Core> HerdrCore<C> {
    fn with(core: C) -> Self {
        Self {
            core,
            terminal: None,
            grouping: Mutex::new(()),
        }
    }

    /// Records which session the terminal runs, as its agent tells the hook.
    pub async fn started(&self, session: &str) -> Outcome<()> {
        let Some(address) = &self.terminal else {
            return Ok(());
        };
        // A `claude -p` that the agent runs is in the same terminal, but in the middle of a turn.
        if self.terminal(address).await?.session_state() == SessionState::Working {
            tracing::debug!(session, "session of a command, not of the terminal");
            return Ok(());
        }
        self.label(address, json!({SESSION: session})).await
    }

    async fn call(&self, method: &'static str, params: Value) -> Result<Value, Refusal> {
        let result = self.core.call(method, params).await;
        match &result {
            Ok(_) => tracing::debug!(method, "herdr-core answered"),
            Err(refusal) => {
                tracing::debug!(method, kind = %refusal.kind, message = %refusal.message, "herdr-core refused");
            }
        }
        result
    }

    async fn terminal(&self, address: &str) -> Outcome<Terminal> {
        let found = self
            .call("terminal.get", json!({"terminal": address}))
            .await;
        read(found.map_err(translate)?)
    }

    /// The terminals of this machine. fil keeps no track of what runs on others.
    async fn terminals(&self) -> Outcome<Vec<Terminal>> {
        let listed = self.call("terminal.list", json!({})).await;
        let mut terminals = read::<Terminals>(listed.map_err(translate)?)?.terminals;
        terminals.retain(|terminal| !terminal.address.contains('/'));
        Ok(terminals)
    }

    async fn running(&self, session: &str) -> Outcome<Terminal> {
        self.terminals()
            .await?
            .into_iter()
            .find(|terminal| terminal.session() == Some(session))
            .ok_or_else(|| {
                tracing::warn!(session, "no herdr-core terminal runs the session");
                BackendError::Failed
            })
    }

    async fn label(&self, address: &str, labels: Value) -> Outcome<()> {
        let params = json!({"terminal": address, "labels": labels});
        self.call("terminal.label", params)
            .await
            .map_err(translate)?;
        Ok(())
    }

    async fn app_arranges(&self) -> Outcome<bool> {
        let document = self.call("doc.get", json!({"name": APP_LAYOUT})).await;
        Ok(!read::<Document>(document.map_err(translate)?)?
            .value
            .is_null())
    }

    async fn input(&self, agent: AgentKind, terminal: &Terminal) -> Outcome<Input> {
        let size = (terminal.cols, terminal.rows);
        let screen = self.core.screen(terminal.address.clone(), size).await;
        let input = input::read(agent, &screen.map_err(translate)?);
        tracing::debug!(terminal = terminal.address, ?input, "input box read");
        Ok(input)
    }

    /// Whether the input box is free, once the draft it held is set aside. herdr-core would add a
    /// message to a draft left alone for a minute, and submit both.
    async fn clear_input(&self, agent: AgentKind, terminal: &Terminal) -> Outcome<bool> {
        match self.input(agent, terminal).await? {
            Input::Empty => return Ok(true),
            Input::Other => return Ok(false),
            Input::Draft => {}
        }
        let params = json!({"terminal": terminal.address, "keys": [STASH]});
        self.call("terminal.keys", params)
            .await
            .map_err(translate)?;
        for _ in 0..STASH_POLLS {
            if self.input(agent, terminal).await? == Input::Empty {
                return Ok(true);
            }
            tokio::time::sleep(STASH_POLL).await;
        }
        Ok(false)
    }

    /// The outcome of the start, once the agent says how it is doing.
    async fn ready(&self, address: &str) -> Outcome<Opened> {
        for _ in 0..START_POLLS {
            let terminal = self.terminal(address).await?;
            if terminal.state != "live" {
                tracing::warn!(address, "the agent stopped as it started");
                return Err(BackendError::Failed);
            }
            match terminal.session_state() {
                SessionState::Unknown => tokio::time::sleep(START_POLL).await,
                SessionState::NeedsUser => return Ok(Opened::NeedsUser),
                _ => return Ok(Opened::Ready),
            }
        }
        tracing::warn!(address, "the agent does not say how it is doing");
        Err(BackendError::Failed)
    }

    async fn end(&self, address: &str) -> Outcome<()> {
        let params = json!({"terminal": address});
        self.call("terminal.kill", params.clone())
            .await
            .map_err(translate)?;
        // It is closed already: this only takes it off the list of finished terminals.
        let _ = self.call("terminal.rm", params).await;
        Ok(())
    }
}

/// The labels that put a terminal in the space of `topic`, next to the sessions already there.
fn grouped(topic: &Group, terminals: &[Terminal]) -> Map<String, Value> {
    let together = terminals
        .iter()
        .filter(|terminal| terminal.belongs_to(topic))
        .find_map(|terminal| Some((terminal, terminal.label(SPACE)?)));
    let (space, name) = match together {
        // The user may have given the space another name.
        Some((terminal, space)) => (
            space.to_owned(),
            terminal.label(SPACE_NAME).unwrap_or(&topic.name),
        ),
        None => (new_id(), topic.name.as_str()),
    };
    labels([
        (SPACE, &space),
        (SPACE_NAME, name),
        (TOPIC, &topic.name),
        // Written even when empty, which removes the scope of the topic the session leaves.
        (SCOPE, &topic.scope),
    ])
}

fn labels<const N: usize>(labels: [(&str, &str); N]) -> Map<String, Value> {
    labels
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.into()))
        .collect()
}

fn new_id() -> String {
    format!("fil-{}", Uuid::new_v4())
}

fn command(launch: &Launch) -> Vec<&str> {
    let mut argv = match (launch.agent, launch.start) {
        (AgentKind::ClaudeCode, Start::New) => vec!["claude", "--session-id"],
        (AgentKind::ClaudeCode, Start::Resume) => vec!["claude", "--resume"],
        // Pi creates the conversation it does not find. `--session` would refuse a session closed
        // before its first message, which Pi does not save.
        (AgentKind::Pi, _) => vec!["pi", "--session-id"],
    };
    argv.push(&launch.session);
    if let Some(model) = &launch.model {
        argv.extend(["--model", model]);
    }
    argv
}

fn read<T: serde::de::DeserializeOwned>(value: Value) -> Outcome<T> {
    serde_json::from_value(value).map_err(|error| {
        tracing::warn!(%error, "herdr-core gave an unexpected answer");
        BackendError::Failed
    })
}

// `map_err` hands the refusal over by value.
#[allow(clippy::needless_pass_by_value)]
fn translate(refusal: Refusal) -> BackendError {
    tracing::warn!(kind = %refusal.kind, message = %refusal.message, "herdr-core failed");
    match refusal.kind.as_str() {
        "not_run" | "unavailable" => BackendError::Unavailable,
        _ => BackendError::Failed,
    }
}

impl<C: Core> Backend for HerdrCore<C> {
    async fn current(&self) -> Outcome<Option<String>> {
        let Some(address) = &self.terminal else {
            return Ok(None);
        };
        let terminal = self.terminal(address).await?;
        Ok(terminal.label(SESSION).map(ToOwned::to_owned))
    }

    async fn states(&self, sessions: Vec<String>) -> Outcome<HashMap<String, SessionState>> {
        if sessions.is_empty() {
            return Ok(HashMap::new());
        }
        let terminals = self.terminals().await?;
        Ok(sessions
            .into_iter()
            .map(|session| {
                let state = terminals
                    .iter()
                    .find(|terminal| terminal.session() == Some(&session))
                    .map_or(SessionState::Closed, Terminal::session_state);
                (session, state)
            })
            .collect())
    }

    async fn sessions(&self) -> Outcome<Vec<OpenSession>> {
        let terminals = self.terminals().await?;
        Ok(terminals
            .iter()
            .filter_map(|terminal| {
                Some(OpenSession {
                    id: terminal.session()?.to_owned(),
                    agent: terminal.agent()?,
                    title: terminal.name().or(terminal.task()).map(ToOwned::to_owned),
                    directory: terminal.directory().to_owned(),
                    state: terminal.session_state(),
                })
            })
            .collect())
    }

    async fn open(&self, launch: Launch) -> Outcome<Opened> {
        let address = {
            let _grouping = self.grouping.lock().await;
            let mut wanted = match &launch.topic {
                Some(topic) => grouped(topic, &self.terminals().await?),
                None => labels([(SPACE, &new_id()), (SPACE_NAME, &launch.title)]),
            };
            wanted.extend(labels([
                (TAB, &new_id()),
                (TAB_NAME, &launch.title),
                (SESSION, &launch.session),
                (SEEN, "0"),
            ]));
            let params = json!({
                "argv": command(&launch),
                "cwd": launch.directory,
                "labels": wanted,
                "keep": true,
                // Otherwise the session would close with the one that opens it.
                "no_parent": true,
            });
            let run = self.call("terminal.run", params).await;
            read::<Terminal>(run.map_err(translate)?)?.address
        };
        let opened = self.ready(&address).await;
        if opened.is_err() {
            // Otherwise every failed attempt leaves a terminal behind.
            let _ = self.end(&address).await;
        }
        opened
    }

    async fn place(&self, session: String, topic: Group, title: String) -> Outcome<Placed> {
        let _grouping = self.grouping.lock().await;
        let terminals = self.terminals().await?;
        let found = terminals
            .iter()
            .find(|terminal| terminal.session() == Some(&session));
        let Some(terminal) = found else {
            return Ok(Placed::NotDisplayed);
        };
        if self.app_arranges().await? {
            tracing::debug!(session, "the Herdr app keeps the session where it is");
            return Ok(Placed::NotDisplayed);
        }
        let mut wanted = labels([(TAB_NAME, &title)]);
        if !terminal.belongs_to(&topic) {
            wanted.extend(grouped(&topic, &terminals));
            // A tab of its own leaves behind what the user opened beside the session.
            wanted.extend(labels([(TAB, &new_id())]));
        }
        self.label(&terminal.address, wanted.into()).await?;
        Ok(Placed::WithTopic)
    }

    async fn rename(&self, topic: Group, name: String, _sessions: Vec<String>) -> Outcome<Renamed> {
        let _grouping = self.grouping.lock().await;
        let terminals = self.terminals().await?;
        let spaces: Vec<_> = terminals
            .iter()
            .filter(|terminal| terminal.belongs_to(&topic))
            .filter_map(|terminal| terminal.label(SPACE))
            .collect();
        let mut shown = false;
        let mut outcome = Ok(());
        for terminal in &terminals {
            let mut wanted = Map::new();
            if terminal.belongs_to(&topic) {
                wanted.extend(labels([(TOPIC, &name)]));
            }
            // Ovis names a space after the first of its terminals that says a name, which may be one
            // the user opened beside a session.
            let together = terminal
                .label(SPACE)
                .is_some_and(|space| spaces.contains(&space));
            if together && terminal.label(SPACE_NAME) == Some(&topic.name) {
                wanted.extend(labels([(SPACE_NAME, &name)]));
                shown = true;
            }
            if !wanted.is_empty() {
                // One terminal that says the new name is enough for the next session to join it.
                outcome = outcome.and(self.label(&terminal.address, wanted.into()).await);
            }
        }
        outcome?;
        if shown && !self.app_arranges().await? {
            Ok(Renamed::Shown)
        } else {
            Ok(Renamed::NotDisplayed)
        }
    }

    async fn set_apart(&self, session: String, topic: Group, title: String) -> Outcome<bool> {
        let _grouping = self.grouping.lock().await;
        let terminals = self.terminals().await?;
        let found = terminals
            .iter()
            .find(|terminal| terminal.session() == Some(&session));
        let Some(terminal) = found else {
            return Ok(false);
        };
        let app_arranges = self.app_arranges().await?;
        // Even under the Herdr app, which ignores them: the next session of the topic would
        // otherwise join the space of this one.
        if terminal.belongs_to(&topic) {
            let wanted = labels([
                (SPACE, &new_id()),
                (SPACE_NAME, &title),
                (TAB, &new_id()),
                (TAB_NAME, &title),
                // An empty label is removed.
                (TOPIC, ""),
                (SCOPE, ""),
            ]);
            self.label(&terminal.address, wanted.into()).await?;
        }
        Ok(!app_arranges)
    }

    async fn name(&self, session: String, title: Option<String>) -> Outcome<bool> {
        let terminals = self.terminals().await?;
        let found = terminals
            .iter()
            .find(|terminal| terminal.session() == Some(&session));
        let Some(terminal) = found else {
            return Ok(false);
        };
        if terminal.name().is_some() {
            return Ok(true);
        }
        let Some(title) = title.as_deref().or(terminal.task()) else {
            return Ok(false);
        };
        self.label(&terminal.address, json!({TAB_NAME: title}))
            .await?;
        Ok(true)
    }

    async fn settled(&self, session: String) -> Outcome<()> {
        loop {
            let terminal = self.running(&session).await?;
            match terminal.session_state() {
                SessionState::Waiting => return Ok(()),
                SessionState::Working => {
                    let params = json!({"terminal": terminal.address, "timeout": WAIT_SECONDS});
                    self.call("terminal.wait", params)
                        .await
                        .map_err(translate)?;
                }
                _ => tokio::time::sleep(BLOCKED_POLL).await,
            }
        }
    }

    async fn tell(&self, session: String, message: String) -> Outcome<Told> {
        let terminal = self.running(&session).await?;
        let agent = terminal.agent().unwrap_or(AgentKind::ClaudeCode);
        if !self.clear_input(agent, &terminal).await? {
            return Ok(Told::UserWriting);
        }
        let params = json!({"terminal": terminal.address, "text": message});
        self.call("terminal.send", params)
            .await
            .map_err(translate)?;
        Ok(Told::Delivered)
    }

    async fn send(&self, session: String, message: String) -> Outcome<()> {
        let terminal = self.running(&session).await?;
        let params = json!({"terminal": terminal.address, "text": message});
        let sent = self.call("terminal.send", params).await;
        if read::<Sent>(sent.map_err(translate)?)?.started == Some(false) {
            tracing::warn!(session, "the agent did not start on the message");
            return Err(BackendError::Failed);
        }
        Ok(())
    }

    /// No client of herdr-core shows a line of text under a terminal or a space.
    fn glance(&self, _glance: Glance) -> impl Future<Output = Outcome<()>> + Send {
        ready(Err(BackendError::Unsupported))
    }

    async fn close(&self, session: String) -> Outcome<()> {
        let terminal = self.running(&session).await?;
        self.end(&terminal.address).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::connection::MockCore;
    use super::*;

    const RULE: &str = "────────";

    type Calls = Arc<Mutex<Vec<(&'static str, Value)>>>;

    /// A herdr-core answering each method, and the calls it got.
    fn core(answers: Vec<(&'static str, Value)>) -> (HerdrCore<MockCore>, Calls) {
        let calls = Calls::default();
        let seen = Arc::clone(&calls);
        let mut core = MockCore::new();
        core.expect_call().returning(move |method, params| {
            seen.lock().unwrap().push((method, params));
            let answer = answers.iter().find(|(name, _)| *name == method);
            let answer = answer.map_or(Value::Null, |(_, answer)| answer.clone());
            Box::pin(async { Ok(answer) })
        });
        (HerdrCore::with(core), calls)
    }

    fn sent(calls: &Calls, method: &str) -> Vec<Value> {
        let calls = calls.lock().unwrap();
        let of_method = calls.iter().filter(|(name, _)| *name == method);
        of_method.map(|(_, params)| params.clone()).collect()
    }

    fn terminal(address: &str, state: &str, labels: &Value) -> Value {
        json!({
            "address": address,
            "cwd": "/home",
            "state": "live",
            "cols": 80,
            "rows": 24,
            "title": "Fix the CI",
            "labels": labels,
            "status": {"app": "claude-code", "state": state},
            "foreground": {"cwd": "/work"},
        })
    }

    fn listed(terminals: &[Value]) -> (&'static str, Value) {
        ("terminal.list", json!({"terminals": terminals}))
    }

    fn topic(scope: &str, name: &str) -> Group {
        Group {
            scope: scope.to_owned(),
            name: name.to_owned(),
        }
    }

    fn launch(start: Start) -> Launch {
        Launch {
            session: "s1".to_owned(),
            agent: AgentKind::ClaudeCode,
            topic: Some(topic("", "SBOM")),
            title: "shared CI".to_owned(),
            directory: "/work".to_owned(),
            model: Some("opus".to_owned()),
            start,
        }
    }

    #[tokio::test]
    async fn a_session_opens_in_the_space_of_its_topic() {
        let there = json!({
            SESSION: "s2", TOPIC: "SBOM", SPACE: "space-1", SPACE_NAME: "Renamed by the user",
        });
        let (herdr_core, calls) = core(vec![
            listed(&[terminal("t2", "idle", &there)]),
            ("terminal.run", terminal("t9", "idle", &json!({}))),
            ("terminal.get", terminal("t9", "idle", &json!({}))),
        ]);

        let opened = herdr_core.open(launch(Start::Resume)).await;

        assert_eq!(opened, Ok(Opened::Ready));
        let run = &sent(&calls, "terminal.run")[0];
        assert_eq!(
            run["argv"],
            json!(["claude", "--resume", "s1", "--model", "opus"])
        );
        assert_eq!(run["cwd"], "/work");
        assert_eq!(run["no_parent"], true);
        assert_eq!(run["labels"][SPACE], "space-1");
        assert_eq!(run["labels"][SPACE_NAME], "Renamed by the user");
        assert_eq!(run["labels"][TAB_NAME], "shared CI");
        assert_eq!(run["labels"][SESSION], "s1");
    }

    #[tokio::test]
    async fn topics_of_the_same_name_in_two_scopes_do_not_share_a_space() {
        let other = json!({TOPIC: "SBOM", SCOPE: "work", SPACE: "space-1"});
        let (herdr_core, calls) = core(vec![
            listed(&[terminal("t2", "idle", &other)]),
            ("terminal.run", terminal("t9", "idle", &json!({}))),
            ("terminal.get", terminal("t9", "idle", &json!({}))),
        ]);

        herdr_core.open(launch(Start::New)).await.unwrap();

        let run = &sent(&calls, "terminal.run")[0];
        assert_ne!(run["labels"][SPACE], "space-1");
        assert_eq!(run["labels"][SPACE_NAME], "SBOM");
    }

    #[tokio::test]
    async fn a_question_asked_before_the_agent_starts_needs_the_user() {
        let mut asking = terminal("t9", "idle", &json!({}));
        asking["status"] = Value::Null;
        asking["records"] = json!({"trust": {"app": "claude-code", "state": "blocked"}});
        let (herdr_core, _) = core(vec![
            listed(&[]),
            ("terminal.run", asking.clone()),
            ("terminal.get", asking),
        ]);

        let opened = herdr_core.open(launch(Start::New)).await;

        assert_eq!(opened, Ok(Opened::NeedsUser));
    }

    #[tokio::test]
    async fn a_session_that_does_not_start_leaves_no_terminal() {
        let mut stopped = terminal("t9", "idle", &json!({}));
        stopped["state"] = json!("finished");
        let (herdr_core, calls) = core(vec![
            listed(&[]),
            ("terminal.run", terminal("t9", "idle", &json!({}))),
            ("terminal.get", stopped),
        ]);

        let opened = herdr_core.open(launch(Start::New)).await;

        assert_eq!(opened, Err(BackendError::Failed));
        assert_eq!(sent(&calls, "terminal.kill"), [json!({"terminal": "t9"})]);
    }

    #[tokio::test]
    async fn an_assigned_session_joins_the_space_of_its_topic_in_a_tab_of_its_own() {
        let assigned = json!({SESSION: "s1", SPACE: "space-9", TAB: "tab-9", SCOPE: "old"});
        let there = json!({SESSION: "s2", TOPIC: "SBOM", SPACE: "space-1", SPACE_NAME: "SBOM"});
        let (herdr_core, calls) = core(vec![
            listed(&[
                terminal("t1", "working", &assigned),
                terminal("t2", "idle", &there),
            ]),
            ("doc.get", json!({"value": null, "version": 0})),
        ]);

        let placed = herdr_core
            .place("s1".to_owned(), topic("", "SBOM"), "shared CI".to_owned())
            .await;

        assert_eq!(placed, Ok(Placed::WithTopic));
        let label = &sent(&calls, "terminal.label")[0];
        assert_eq!(label["terminal"], "t1");
        assert_eq!(label["labels"][SPACE], "space-1");
        assert_ne!(label["labels"][TAB], "tab-9");
        assert_eq!(label["labels"][TAB_NAME], "shared CI");
        assert_eq!(label["labels"][SCOPE], "");
    }

    #[tokio::test]
    async fn a_session_already_with_its_topic_is_only_renamed() {
        let labels = json!({SESSION: "s1", TOPIC: "SBOM", SPACE: "space-1", TAB: "tab-1"});
        let (herdr_core, calls) = core(vec![
            listed(&[terminal("t1", "idle", &labels)]),
            ("doc.get", json!({"value": null, "version": 0})),
        ]);

        herdr_core
            .place("s1".to_owned(), topic("", "SBOM"), "shared CI".to_owned())
            .await
            .unwrap();

        assert_eq!(
            sent(&calls, "terminal.label"),
            [json!({"terminal": "t1", "labels": {TAB_NAME: "shared CI"}})]
        );
    }

    #[tokio::test]
    async fn a_session_the_herdr_app_arranges_stays_where_it_is() {
        let (herdr_core, calls) = core(vec![
            listed(&[terminal("t1", "idle", &json!({SESSION: "s1"}))]),
            ("doc.get", json!({"value": {"spaces": []}, "version": 3})),
        ]);

        let placed = herdr_core
            .place("s1".to_owned(), topic("", "SBOM"), "shared CI".to_owned())
            .await;

        assert_eq!(placed, Ok(Placed::NotDisplayed));
        assert_eq!(sent(&calls, "terminal.label").len(), 0);
    }

    async fn renamed(terminals: &[Value], layout: Value) -> (Outcome<Renamed>, Vec<Value>) {
        let (herdr_core, calls) = core(vec![
            listed(terminals),
            ("doc.get", json!({"value": layout})),
        ]);
        let renamed = herdr_core
            .rename(topic("", "SBOM"), "Supply chain".to_owned(), Vec::new())
            .await;
        (renamed, sent(&calls, "terminal.label"))
    }

    #[tokio::test]
    async fn the_whole_space_of_a_topic_follows_its_name() {
        let session = json!({SESSION: "s1", TOPIC: "SBOM", SPACE: "a", SPACE_NAME: "SBOM"});
        let beside = json!({SPACE: "a", SPACE_NAME: "SBOM"});
        let elsewhere = json!({SPACE: "b", SPACE_NAME: "SBOM"});
        let other_scope = json!({TOPIC: "SBOM", SCOPE: "work", SPACE: "c", SPACE_NAME: "SBOM"});
        let terminals = [
            terminal("t1", "working", &session),
            terminal("t2", "idle", &beside),
            terminal("t3", "idle", &elsewhere),
            terminal("t4", "idle", &other_scope),
        ];

        let (renamed, labelled) = renamed(&terminals, Value::Null).await;

        assert_eq!(renamed, Ok(Renamed::Shown));
        assert_eq!(
            labelled,
            [
                json!({"terminal": "t1", "labels": {TOPIC: "Supply chain", SPACE_NAME: "Supply chain"}}),
                json!({"terminal": "t2", "labels": {SPACE_NAME: "Supply chain"}}),
            ]
        );
    }

    #[tokio::test]
    async fn a_space_the_user_named_keeps_its_name_and_stays_the_one_of_the_topic() {
        let named = json!({SESSION: "s1", TOPIC: "SBOM", SPACE: "a", SPACE_NAME: "mine"});

        let (renamed, labelled) = renamed(&[terminal("t1", "idle", &named)], Value::Null).await;

        assert_eq!(renamed, Ok(Renamed::NotDisplayed));
        assert_eq!(
            labelled,
            [json!({"terminal": "t1", "labels": {TOPIC: "Supply chain"}})]
        );
    }

    #[tokio::test]
    async fn the_herdr_app_does_not_show_the_new_name_of_a_topic() {
        let session = json!({SESSION: "s1", TOPIC: "SBOM", SPACE: "a", SPACE_NAME: "SBOM"});

        let (renamed, labelled) =
            renamed(&[terminal("t1", "idle", &session)], json!({"spaces": []})).await;

        assert_eq!(renamed, Ok(Renamed::NotDisplayed));
        assert_eq!(labelled[0]["labels"][TOPIC], "Supply chain");
    }

    async fn set_apart_from(name: &str, layout: Value) -> (Outcome<bool>, Vec<Value>) {
        let labels = json!({SESSION: "s1", TOPIC: "SBOM", SPACE: "space-1", TAB: "tab-1"});
        let (herdr_core, calls) = core(vec![
            listed(&[terminal("t1", "working", &labels)]),
            ("doc.get", json!({"value": layout, "version": 0})),
        ]);
        let apart = herdr_core
            .set_apart("s1".to_owned(), topic("", name), "shared CI".to_owned())
            .await;
        (apart, sent(&calls, "terminal.label"))
    }

    #[tokio::test]
    async fn a_session_leaves_the_space_of_its_topic_for_one_of_its_own() {
        let (apart, labelled) = set_apart_from("SBOM", Value::Null).await;

        assert_eq!(apart, Ok(true));
        let labels = &labelled[0]["labels"];
        assert_ne!(labels[SPACE], "space-1");
        assert_ne!(labels[TAB], "tab-1");
        assert_eq!(labels[SPACE_NAME], "shared CI");
        assert_eq!(labels[TOPIC], "");
    }

    #[tokio::test]
    async fn a_session_in_the_space_of_another_topic_stays_there() {
        let (apart, labelled) = set_apart_from("Docs", Value::Null).await;

        assert_eq!(apart, Ok(true));
        assert_eq!(labelled.len(), 0, "{labelled:?}");
    }

    #[tokio::test]
    async fn a_session_the_herdr_app_arranges_only_loses_the_label_of_its_topic() {
        let (apart, labelled) = set_apart_from("SBOM", json!({"spaces": []})).await;

        assert_eq!(apart, Ok(false));
        assert_eq!(labelled[0]["labels"][TOPIC], "");
    }

    #[tokio::test]
    async fn the_state_of_a_session_is_what_its_agent_reports() {
        let cases = [
            ("working", SessionState::Working),
            ("idle", SessionState::Waiting),
            ("done", SessionState::Waiting),
            ("error", SessionState::Waiting),
            ("blocked", SessionState::NeedsUser),
            ("dancing", SessionState::Unknown),
        ];
        for (reported, expected) in cases {
            let running = terminal("t1", reported, &json!({SESSION: "s1"}));
            let (herdr_core, _) = core(vec![listed(&[running])]);

            let states = herdr_core.states(vec!["s1".to_owned()]).await.unwrap();

            assert_eq!(states["s1"], expected, "{reported}");
        }
    }

    #[tokio::test]
    async fn a_session_is_closed_once_only_its_shell_is_left() {
        let mut shell = terminal("t1", "idle", &json!({SESSION: "s1"}));
        shell["status"] = Value::Null;
        let (herdr_core, _) = core(vec![listed(&[shell])]);

        let states = herdr_core.states(vec!["s1".to_owned()]).await.unwrap();

        assert_eq!(states["s1"], SessionState::Closed);
    }

    #[tokio::test]
    async fn lists_the_sessions_of_this_machine() {
        let (herdr_core, _) = core(vec![listed(&[
            terminal("t1", "idle", &json!({SESSION: "s1"})),
            terminal("t2", "idle", &json!({SESSION: "s2", TAB_NAME: "shared CI"})),
            terminal("t3", "idle", &json!({})),
            terminal("vps/t4", "idle", &json!({SESSION: "s4"})),
        ])]);

        let sessions = herdr_core.sessions().await.unwrap();

        let read: Vec<_> = sessions
            .iter()
            .map(|open| {
                (
                    open.id.as_str(),
                    open.title.as_deref(),
                    open.directory.as_str(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                ("s1", Some("Fix the CI"), "/work"),
                ("s2", Some("shared CI"), "/work"),
            ]
        );
    }

    #[tokio::test]
    async fn a_name_the_user_reads_already_stays() {
        let named = json!({SESSION: "s1", TAB_NAME: "mine"});
        let (herdr_core, calls) = core(vec![listed(&[terminal("t1", "idle", &named)])]);

        let has_name = herdr_core
            .name("s1".to_owned(), Some("shared CI".to_owned()))
            .await;

        assert_eq!(has_name, Ok(true));
        assert_eq!(sent(&calls, "terminal.label").len(), 0);
    }

    #[tokio::test]
    async fn a_session_without_a_title_is_named_after_its_work() {
        let unnamed = terminal("t1", "idle", &json!({SESSION: "s1"}));
        let (herdr_core, calls) = core(vec![listed(&[unnamed])]);

        herdr_core.name("s1".to_owned(), None).await.unwrap();

        assert_eq!(
            sent(&calls, "terminal.label"),
            [json!({"terminal": "t1", "labels": {TAB_NAME: "Fix the CI"}})]
        );
    }

    /// A core whose only terminal runs `s1`, and shows each of `inputs` in turn.
    fn typed(inputs: Vec<&'static str>) -> (HerdrCore<MockCore>, Calls) {
        let running = terminal("t1", "idle", &json!({SESSION: "s1"}));
        let (mut herdr_core, calls) = core(vec![listed(&[running])]);
        let mut inputs = inputs.into_iter();
        herdr_core.core.expect_screen().returning(move |_, _| {
            let screen = format!("{RULE}\r\n❯\u{a0}{}\r\n{RULE}", inputs.next().unwrap());
            Box::pin(async { Ok(screen) })
        });
        (herdr_core, calls)
    }

    #[tokio::test]
    async fn sets_a_draft_aside_before_it_gives_a_message() {
        let (herdr_core, calls) = typed(vec!["my draft", "my draft", ""]);

        let told = herdr_core.tell("s1".to_owned(), "hello".to_owned()).await;

        assert_eq!(told, Ok(Told::Delivered));
        assert_eq!(
            sent(&calls, "terminal.keys"),
            [json!({"terminal": "t1", "keys": [STASH]})]
        );
        assert_eq!(
            sent(&calls, "terminal.send"),
            [json!({"terminal": "t1", "text": "hello"})]
        );
    }

    #[tokio::test]
    async fn sends_nothing_when_what_the_user_writes_stays() {
        tokio::time::pause();
        let (herdr_core, calls) = typed(vec!["my draft"; STASH_POLLS + 1]);

        let told = herdr_core.tell("s1".to_owned(), "hello".to_owned()).await;

        assert_eq!(told, Ok(Told::UserWriting));
        assert_eq!(sent(&calls, "terminal.send").len(), 0);
    }

    #[tokio::test]
    async fn a_brief_the_agent_does_not_start_on_has_failed() {
        let (herdr_core, _) = core(vec![
            listed(&[terminal("t1", "idle", &json!({SESSION: "s1"}))]),
            ("terminal.send", json!({"started": false, "turn": 0})),
        ]);

        let sent = herdr_core.send("s1".to_owned(), "hello".to_owned()).await;

        assert_eq!(sent, Err(BackendError::Failed));
    }

    #[tokio::test]
    async fn a_terminal_remembers_the_session_that_starts_in_it() {
        let (mut herdr_core, calls) = core(vec![(
            "terminal.get",
            terminal("t1", "idle", &json!({SESSION: "s1"})),
        )]);
        herdr_core.terminal = Some("t1".to_owned());

        herdr_core.started("s2").await.unwrap();

        assert_eq!(
            sent(&calls, "terminal.label"),
            [json!({"terminal": "t1", "labels": {SESSION: "s2"}})]
        );
    }

    #[tokio::test]
    async fn an_agent_that_a_working_one_runs_does_not_take_its_place() {
        let (mut herdr_core, calls) = core(vec![(
            "terminal.get",
            terminal("t1", "working", &json!({SESSION: "s1"})),
        )]);
        herdr_core.terminal = Some("t1".to_owned());

        herdr_core.started("s2").await.unwrap();

        assert_eq!(sent(&calls, "terminal.label").len(), 0);
    }

    #[tokio::test]
    async fn the_current_session_is_the_one_of_the_terminal() {
        let (mut herdr_core, _) = core(vec![(
            "terminal.get",
            terminal("t1", "idle", &json!({SESSION: "s2"})),
        )]);
        herdr_core.terminal = Some("t1".to_owned());

        let current = herdr_core.current().await;

        assert_eq!(current, Ok(Some("s2".to_owned())));
    }
}
