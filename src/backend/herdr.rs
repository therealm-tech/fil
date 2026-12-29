//! Displays sessions in [herdr](https://herdr.dev): a topic is a workspace, a session a tab in it.

use std::collections::HashMap;
use std::future::Future;
use std::process::{Output, Stdio};

use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::Mutex;

use super::input::{self, Input, STASH, STASH_POLL, STASH_POLLS};
use super::title::{self, says_something};
use super::{
    AgentKind, Backend, BackendError, Glance, Group, Health, Launch, OpenSession, Opened, Outcome,
    Placed, Renamed, SessionState, Start, Told,
};

const START_TIMEOUT_MS: &str = "60000";
/// The names the side bar rows of the user refer to, as `$prs`. A row is a single line, and a colour
/// belongs to a name: each state has its own.
const TOKEN: &str = "prs";
const ITEM_TOKENS: [&str; 5] = ["pr1", "pr2", "pr3", "pr4", "pr5"];
const STATES: [(Health, &str); 5] = [
    (Health::Failing, "_failing"),
    (Health::Waiting, "_waiting"),
    (Health::Passing, "_passing"),
    (Health::Draft, "_draft"),
    (Health::Unknown, ""),
];
const DOT: &str = "•";
/// Tells apart the workspaces of two topics of the same name. herdr forgets it when it restarts.
const SCOPE_TOKEN: &str = "fil_scope";
/// herdr refuses a report that names more of them.
const TOKENS_PER_REPORT: usize = 16;
const TOKEN_TTL_MS: &str = "300000";
const PROMPT_TIMEOUT_MS: &str = "15000";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Refusal {
    code: String,
    message: String,
}

impl Refusal {
    fn new(code: &str, message: &impl ToString) -> Self {
        Self {
            code: code.to_owned(),
            message: message.to_string(),
        }
    }
}

#[cfg_attr(test, mockall::automock)]
pub trait Cli: Send + Sync {
    /// Runs `herdr` with `args`, and gives the `result` it prints.
    fn run(&self, args: Vec<String>) -> impl Future<Output = Result<Value, Refusal>> + Send;

    /// Runs `herdr` with `args`, and gives the text it prints.
    fn text(&self, args: Vec<String>) -> impl Future<Output = Result<String, Refusal>> + Send;
}

pub struct Process;

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    result: Value,
    error: Option<Refusal>,
}

impl Process {
    async fn output(args: Vec<String>) -> Result<Output, Refusal> {
        Command::new("herdr")
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| Refusal::new("not_run", &error))
    }
}

impl Cli for Process {
    async fn run(&self, args: Vec<String>) -> Result<Value, Refusal> {
        let output = Self::output(args).await?;
        parse(output.status.success(), &output.stdout, &output.stderr)
    }

    async fn text(&self, args: Vec<String>) -> Result<String, Refusal> {
        let output = Self::output(args).await?;
        if !output.status.success() {
            parse(false, &output.stdout, &output.stderr)?;
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// A leading space keeps a message starting with a dash from being read as an option.
fn as_argument(message: String) -> String {
    if message.starts_with('-') {
        format!(" {message}")
    } else {
        message
    }
}

fn parse(success: bool, stdout: &[u8], stderr: &[u8]) -> Result<Value, Refusal> {
    // Some commands have nothing to say when they succeed.
    if success && stdout.trim_ascii().is_empty() {
        return Ok(Value::Null);
    }
    let printed = if success { stdout } else { stderr };
    match serde_json::from_slice::<Answer>(printed) {
        Ok(Answer {
            error: Some(error), ..
        }) => Err(error),
        Ok(answer) if success => Ok(answer.result),
        _ => Err(Refusal::new(
            "unreadable",
            &String::from_utf8_lossy(printed),
        )),
    }
}

#[derive(Deserialize)]
struct Agents {
    agents: Vec<Agent>,
}

#[derive(Deserialize)]
struct Agent {
    pane_id: String,
    tab_id: String,
    workspace_id: String,
    focused: bool,
    cwd: String,
    #[serde(rename = "terminal_title_stripped")]
    title: Option<String>,
    #[serde(rename = "agent")]
    kind: Option<String>,
    #[serde(rename = "agent_status")]
    status: String,
    name: Option<String>,
    #[serde(rename = "agent_session")]
    session: Option<AgentSession>,
}

#[derive(Deserialize)]
struct Tabs {
    tabs: Vec<Tab>,
}

#[derive(Deserialize)]
struct Tab {
    tab_id: String,
    label: String,
}

#[derive(Deserialize)]
struct Workspaces {
    workspaces: Vec<Workspace>,
}

#[derive(Deserialize)]
struct Workspace {
    #[serde(rename = "workspace_id")]
    id: String,
    label: String,
    tokens: Option<HashMap<String, String>>,
}

impl Workspace {
    fn scope(&self) -> Option<&str> {
        self.tokens.as_ref()?.get(SCOPE_TOKEN).map(String::as_str)
    }
}

#[derive(Deserialize)]
struct AgentSession {
    #[serde(default)]
    kind: Reference,
    value: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reference {
    /// The file that holds the conversation, which is what Pi tells herdr.
    Path,
    #[default]
    #[serde(other)]
    Id,
}

impl AgentSession {
    fn id(&self) -> Option<&str> {
        match self.kind {
            Reference::Id => Some(&self.value),
            // Pi names it `<date>_<id>.jsonl`.
            Reference::Path => {
                let (_, name) = self.value.rsplit_once(['/', '\\'])?;
                let (_, id) = name.strip_suffix(".jsonl")?.split_once('_')?;
                Some(id)
            }
        }
    }
}

fn kind(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::ClaudeCode => "claude",
        AgentKind::Pi => "pi",
    }
}

impl Agent {
    /// herdr learns a session's id from a hook, so not while the agent asks to trust its directory,
    /// nor always after. The name is what identifies the sessions fil opened meanwhile.
    fn runs(&self, session: &str) -> bool {
        self.session.as_ref().and_then(AgentSession::id) == Some(session)
            || self.name.as_deref() == Some(&agent_name(session))
    }

    fn agent(&self) -> Option<AgentKind> {
        [AgentKind::ClaudeCode, AgentKind::Pi]
            .into_iter()
            .find(|agent| self.kind.as_deref() == Some(kind(*agent)))
    }

    /// What the agent says it works on.
    fn task(&self) -> Option<&str> {
        title::task(self.agent(), self.title.as_deref()?, &self.cwd)
    }

    fn state(&self) -> SessionState {
        match self.status.as_str() {
            "working" => SessionState::Working,
            "idle" | "done" => SessionState::Waiting,
            "blocked" => SessionState::NeedsUser,
            _ => SessionState::Unknown,
        }
    }
}

/// herdr names hold 32 characters, which leaves 28 of a UUID's 32 digits.
fn agent_name(session: &str) -> String {
    let digits = session.chars().filter(char::is_ascii_alphanumeric);
    let mut name = "fil-".to_owned();
    name.extend(digits.take(28).map(|c| c.to_ascii_lowercase()));
    name
}

/// herdr reads an argument starting with a dash as an option.
fn label(text: &str) -> &str {
    text.trim_start_matches(['-', ' '])
}

/// The focus of the user follows a session they are looking at.
fn focus(agent: &Agent) -> &'static str {
    if agent.focused {
        "--focus"
    } else {
        "--no-focus"
    }
}

pub struct Herdr<C> {
    cli: C,
    pane: Option<String>,
    /// Held from looking a workspace up to creating it: an agent assigns several sessions at once,
    /// and each would create the workspace of a new topic.
    grouping: Mutex<()>,
}

impl Herdr<Process> {
    /// `pane` is the one this process runs in.
    pub fn new(pane: Option<String>) -> Self {
        Self {
            pane,
            ..Self::with(Process)
        }
    }
}

impl<C: Cli> Herdr<C> {
    fn with(cli: C) -> Self {
        Self {
            cli,
            pane: None,
            grouping: Mutex::new(()),
        }
    }

    async fn run(&self, args: &[&str]) -> Result<Value, Refusal> {
        let command = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
        let result = self
            .cli
            .run(args.iter().map(ToString::to_string).collect())
            .await;
        match &result {
            Ok(_) => tracing::debug!(%command, "herdr answered"),
            Err(refusal) => {
                tracing::debug!(%command, code = %refusal.code, message = %refusal.message, "herdr refused");
            }
        }
        result
    }

    async fn agents(&self) -> Outcome<Vec<Agent>> {
        let result = self.run(&["agent", "list"]).await.map_err(translate)?;
        Ok(read::<Agents>(result)?.agents)
    }

    async fn running(&self, session: &str) -> Outcome<Agent> {
        self.agents()
            .await?
            .into_iter()
            .find(|agent| agent.runs(session))
            .ok_or_else(|| {
                tracing::warn!(session, "no herdr agent runs the session");
                BackendError::Failed
            })
    }

    /// The workspace of a topic. One that says no scope goes to the first topic of its name that
    /// looks for it, and those `near`, where sessions of the topic are, come before the others.
    async fn workspace_of(&self, topic: &Group, near: &[&str]) -> Outcome<Option<String>> {
        let listed = self.run(&["workspace", "list"]).await.map_err(translate)?;
        let named: Vec<_> = read::<Workspaces>(listed)?
            .workspaces
            .into_iter()
            .filter(|workspace| workspace.label == label(&topic.name))
            .collect();
        let of_scope = |scope: Option<&str>| {
            let mut found: Vec<_> = named.iter().filter(|w| w.scope() == scope).collect();
            found.sort_by_key(|workspace| !near.contains(&workspace.id.as_str()));
            found.first().map(|workspace| workspace.id.clone())
        };
        if topic.scope.is_empty() {
            return Ok(of_scope(None));
        }
        if let Some(id) = of_scope(Some(&topic.scope)) {
            return Ok(Some(id));
        }
        let Some(id) = of_scope(None) else {
            return Ok(None);
        };
        self.mark(&id, topic).await;
        Ok(Some(id))
    }

    /// Without its mark, the workspace is still found by its name.
    async fn mark(&self, workspace: &str, topic: &Group) {
        let token = format!("{SCOPE_TOKEN}={}", topic.scope);
        let args = [
            "workspace",
            "report-metadata",
            workspace,
            "--source",
            "fil",
            "--token",
            &token,
        ];
        if let Err(refusal) = self.run(&args).await {
            tracing::warn!(code = %refusal.code, message = %refusal.message, "scope not marked");
        }
    }

    async fn input(&self, agent: AgentKind, pane: &str) -> Outcome<Input> {
        let args = [
            "pane", "read", pane, "--source", "visible", "--format", "ansi",
        ];
        let screen = self
            .cli
            .text(args.map(ToOwned::to_owned).to_vec())
            .await
            .map_err(translate)?;
        let input = input::read(agent, &screen);
        tracing::debug!(pane, ?input, "input box read");
        Ok(input)
    }

    /// Whether the input box is free, once the draft it held is set aside.
    async fn clear_input(&self, agent: AgentKind, pane: &str) -> Outcome<bool> {
        match self.input(agent, pane).await? {
            Input::Empty => return Ok(true),
            Input::Other => return Ok(false),
            Input::Draft => {}
        }
        self.run(&["pane", "send-keys", pane, STASH])
            .await
            .map_err(translate)?;
        for _ in 0..STASH_POLLS {
            if self.input(agent, pane).await? == Input::Empty {
                return Ok(true);
            }
            tokio::time::sleep(STASH_POLL).await;
        }
        Ok(false)
    }

    /// Replaces the text of side bar tokens, and removes those without any.
    async fn report(
        &self,
        kind: &str,
        id: &str,
        tokens: &[(String, Option<String>)],
    ) -> Outcome<()> {
        for tokens in tokens.chunks(TOKENS_PER_REPORT) {
            let mut args: Vec<_> = [kind, "report-metadata", id, "--source", "fil"]
                .map(ToOwned::to_owned)
                .to_vec();
            for (name, text) in tokens {
                match text {
                    Some(text) => args.extend(["--token".to_owned(), format!("{name}={text}")]),
                    None => args.extend(["--clear-token".to_owned(), name.clone()]),
                }
            }
            args.extend(["--ttl-ms", TOKEN_TTL_MS].map(ToOwned::to_owned));
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            self.run(&args).await.map_err(translate)?;
        }
        Ok(())
    }

    /// The pane of a new tab in the workspace of the topic, or of a session without one.
    async fn new_pane(&self, launch: &Launch) -> Outcome<String> {
        let title = label(&launch.title);
        let group = launch
            .topic
            .as_ref()
            .map_or(title, |topic| label(&topic.name));
        let _grouping = self.grouping.lock().await;
        let workspace = match &launch.topic {
            Some(topic) => self.workspace_of(topic, &[]).await?,
            None => None,
        };
        let directory = launch.directory.as_str();
        let created = match &workspace {
            Some(id) => {
                self.run(&[
                    "tab",
                    "create",
                    "--workspace",
                    id,
                    "--cwd",
                    directory,
                    "--label",
                    title,
                    "--no-focus",
                ])
                .await
            }
            None => {
                self.run(&[
                    "workspace",
                    "create",
                    "--cwd",
                    directory,
                    "--label",
                    group,
                    "--no-focus",
                ])
                .await
            }
        }
        .map_err(translate)?;
        if workspace.is_none() {
            let tab = text(&created["tab"]["tab_id"])?;
            self.run(&["tab", "rename", &tab, title])
                .await
                .map_err(translate)?;
            if let Some(topic) = launch
                .topic
                .as_ref()
                .filter(|topic| !topic.scope.is_empty())
            {
                self.mark(&text(&created["workspace"]["workspace_id"])?, topic)
                    .await;
            }
        }
        text(&created["root_pane"]["pane_id"])
    }
}

fn read<T: serde::de::DeserializeOwned>(value: Value) -> Outcome<T> {
    serde_json::from_value(value).map_err(|error| {
        tracing::warn!(%error, "herdr gave an unexpected answer");
        BackendError::Failed
    })
}

fn text(value: &Value) -> Outcome<String> {
    read(value.clone())
}

// `map_err` hands the refusal over by value.
#[allow(clippy::needless_pass_by_value)]
fn translate(refusal: Refusal) -> BackendError {
    tracing::warn!(code = %refusal.code, message = %refusal.message, "herdr failed");
    match refusal.code.as_str() {
        "not_run" | "server_not_running" => BackendError::Unavailable,
        _ => BackendError::Failed,
    }
}

impl<C: Cli> Backend for Herdr<C> {
    async fn current(&self) -> Outcome<Option<String>> {
        let Some(pane) = &self.pane else {
            return Ok(None);
        };
        // herdr still answers to the first id of a pane that moved.
        let mut found = self.run(&["pane", "get", pane]).await.map_err(translate)?;
        let session: Option<AgentSession> = read(found["pane"]["agent_session"].take())?;
        Ok(session.and_then(|session| session.id().map(ToOwned::to_owned)))
    }

    async fn states(&self, sessions: Vec<String>) -> Outcome<HashMap<String, SessionState>> {
        if sessions.is_empty() {
            return Ok(HashMap::new());
        }
        let agents = self.agents().await?;
        Ok(sessions
            .into_iter()
            .map(|session| {
                let state = agents
                    .iter()
                    .find(|agent| agent.runs(&session))
                    .map_or(SessionState::Closed, Agent::state);
                (session, state)
            })
            .collect())
    }

    async fn sessions(&self) -> Outcome<Vec<OpenSession>> {
        let (agents, tabs) = tokio::join!(self.agents(), self.run(&["tab", "list"]));
        let tabs = read::<Tabs>(tabs.map_err(translate)?)?.tabs;
        Ok(agents?
            .into_iter()
            .filter_map(|agent| {
                let label = tabs
                    .iter()
                    .find(|tab| tab.tab_id == agent.tab_id)
                    .map(|tab| tab.label.as_str());
                Some(OpenSession {
                    id: agent.session.as_ref()?.id()?.to_owned(),
                    agent: agent.agent()?,
                    title: label
                        .filter(|label| says_something(label))
                        .or(agent.task())
                        .map(ToOwned::to_owned),
                    state: agent.state(),
                    directory: agent.cwd,
                })
            })
            .collect())
    }

    async fn open(&self, launch: Launch) -> Outcome<Opened> {
        let pane = self.new_pane(&launch).await?;
        let name = agent_name(&launch.session);
        let session = match (launch.agent, launch.start) {
            // Pi creates the conversation it does not find. `--session` would refuse a session closed
            // before its first message, which Pi does not save.
            (AgentKind::ClaudeCode, Start::New) | (AgentKind::Pi, _) => "--session-id",
            (AgentKind::ClaudeCode, Start::Resume) => "--resume",
        };
        let mut args = vec![
            "agent",
            "start",
            &name,
            "--kind",
            kind(launch.agent),
            "--pane",
            &pane,
            "--timeout",
            START_TIMEOUT_MS,
            "--",
            session,
            &launch.session,
        ];
        if let Some(model) = &launch.model {
            args.extend(["--model", model]);
        }
        match self.run(&args).await {
            // herdr takes Pi for ready while it asks whether to trust the directory.
            Ok(_)
                if launch.agent == AgentKind::Pi
                    && self.input(launch.agent, &pane).await == Ok(Input::Other) =>
            {
                Ok(Opened::NeedsUser)
            }
            Ok(_) => Ok(Opened::Ready),
            Err(refusal) if refusal.code == "agent_not_ready" => Ok(Opened::NeedsUser),
            Err(refusal) => {
                let error = translate(refusal);
                // Otherwise every failed attempt leaves an empty tab behind.
                let _ = self.run(&["pane", "close", &pane]).await;
                Err(error)
            }
        }
    }

    async fn place(&self, session: String, topic: Group, title: String) -> Outcome<Placed> {
        let _grouping = self.grouping.lock().await;
        let agents = self.agents().await?;
        let Some(agent) = agents.iter().find(|agent| agent.runs(&session)) else {
            return Ok(Placed::NotDisplayed);
        };
        let title = label(&title);
        let focus = focus(agent);
        let workspace = self.workspace_of(&topic, &[&agent.workspace_id]).await?;
        match &workspace {
            Some(id) if *id == agent.workspace_id => {
                self.run(&["tab", "rename", &agent.tab_id, title]).await
            }
            Some(id) => {
                self.run(&[
                    "pane",
                    "move",
                    &agent.pane_id,
                    "--new-tab",
                    "--workspace",
                    id,
                    "--label",
                    title,
                    focus,
                ])
                .await
            }
            None => {
                self.run(&[
                    "pane",
                    "move",
                    &agent.pane_id,
                    "--new-workspace",
                    "--label",
                    label(&topic.name),
                    "--tab-label",
                    title,
                    focus,
                ])
                .await
            }
        }
        .map_err(translate)?;
        if workspace.is_none() && !topic.scope.is_empty() {
            // The new workspace has no mark, so looking it up puts one.
            self.workspace_of(&topic, &[]).await?;
        }
        Ok(Placed::WithTopic)
    }

    async fn rename(&self, topic: Group, name: String, sessions: Vec<String>) -> Outcome<Renamed> {
        let _grouping = self.grouping.lock().await;
        let agents = self.agents().await?;
        let near: Vec<_> = agents
            .iter()
            .filter(|agent| sessions.iter().any(|session| agent.runs(session)))
            .map(|agent| agent.workspace_id.as_str())
            .collect();
        let Some(workspace) = self.workspace_of(&topic, &near).await? else {
            return Ok(Renamed::NotDisplayed);
        };
        self.run(&["workspace", "rename", &workspace, label(&name)])
            .await
            .map_err(translate)?;
        Ok(Renamed::Shown)
    }

    async fn set_apart(&self, session: String, topic: Group, title: String) -> Outcome<bool> {
        let _grouping = self.grouping.lock().await;
        let agents = self.agents().await?;
        let Some(agent) = agents.iter().find(|agent| agent.runs(&session)) else {
            return Ok(false);
        };
        let workspace = self.workspace_of(&topic, &[&agent.workspace_id]).await?;
        if workspace.as_ref() != Some(&agent.workspace_id) {
            tracing::debug!(session, "the session is not in the workspace of its topic");
            return Ok(true);
        }
        let title = label(&title);
        self.run(&[
            "pane",
            "move",
            &agent.pane_id,
            "--new-workspace",
            "--label",
            title,
            "--tab-label",
            title,
            focus(agent),
        ])
        .await
        .map_err(translate)?;
        Ok(true)
    }

    async fn name(&self, session: String, title: Option<String>) -> Outcome<bool> {
        let (agents, tabs) = tokio::join!(self.agents(), self.run(&["tab", "list"]));
        let tabs = read::<Tabs>(tabs.map_err(translate)?)?.tabs;
        let agents = agents?;
        let agent = agents.iter().find(|agent| agent.runs(&session));
        let Some((agent, tab)) = agent.and_then(|agent| {
            let tab = tabs.iter().find(|tab| tab.tab_id == agent.tab_id)?;
            Some((agent, tab))
        }) else {
            return Ok(false);
        };
        if says_something(&tab.label) {
            return Ok(true);
        }
        let Some(title) = title.as_deref().or(agent.task()) else {
            return Ok(false);
        };
        self.run(&["tab", "rename", &tab.tab_id, label(title)])
            .await
            .map_err(translate)?;
        Ok(true)
    }

    async fn settled(&self, session: String) -> Outcome<()> {
        let pane = self.running(&session).await?.pane_id;
        self.run(&["agent", "wait", &pane, "--until", "idle", "--until", "done"])
            .await
            .map_err(translate)?;
        Ok(())
    }

    async fn tell(&self, session: String, message: String) -> Outcome<Told> {
        let agent = self.running(&session).await?;
        let pane = &agent.pane_id;
        let kind = agent.agent().unwrap_or(AgentKind::ClaudeCode);
        if !self.clear_input(kind, pane).await? {
            return Ok(Told::UserWriting);
        }
        self.run(&["agent", "prompt", pane, &as_argument(message)])
            .await
            .map_err(translate)?;
        Ok(Told::Delivered)
    }

    async fn send(&self, session: String, message: String) -> Outcome<()> {
        let pane = self.running(&session).await?.pane_id;
        let message = as_argument(message);
        self.run(&[
            "agent",
            "prompt",
            &pane,
            &message,
            "--wait",
            "--until",
            "working",
            "--timeout",
            PROMPT_TIMEOUT_MS,
        ])
        .await
        .map_err(translate)?;
        Ok(())
    }

    async fn glance(&self, glance: Glance) -> Outcome<()> {
        let agents = self.agents().await?;
        let agent = agents
            .iter()
            .find(|agent| agent.runs(&glance.session))
            .ok_or(BackendError::Failed)?;
        let listed = &glance.pull_requests;
        let mut tokens = Vec::new();
        for (at, name) in ITEM_TOKENS.iter().enumerate() {
            tokens.extend(STATES.map(|(health, suffix)| {
                let item = listed.get(at).filter(|item| item.health == health);
                let text = item.map(|item| format!("{DOT} {}", item.text));
                (format!("{name}{suffix}"), text)
            }));
        }
        self.report("pane", &agent.pane_id, &tokens).await?;
        if let Some((topic, summary)) = &glance.topic
            && let Some(workspace) = self.workspace_of(topic, &[&agent.workspace_id]).await?
        {
            let open = summary.map(|summary| match summary.open {
                1 => "1 PR".to_owned(),
                many => format!("{many} PRs"),
            });
            let some = |count: usize| (count > 0).then(|| format!("{DOT} {count}"));
            let tokens = [
                (TOKEN.to_owned(), open),
                (
                    format!("{TOKEN}_failing"),
                    summary.and_then(|summary| some(summary.failing)),
                ),
                (
                    format!("{TOKEN}_waiting"),
                    summary.and_then(|summary| some(summary.waiting)),
                ),
            ];
            self.report("workspace", &workspace, &tokens).await?;
        }
        Ok(())
    }

    async fn close(&self, session: String) -> Outcome<()> {
        let pane = self.running(&session).await?.pane_id;
        self.run(&["pane", "close", &pane])
            .await
            .map_err(translate)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;
    use crate::backend::{Item, Summary};

    const ID: &str = "dce8015c-c9ca-446a-a023-68e50b4eadbb";
    const NAME: &str = "fil-dce8015cc9ca446aa02368e50b4e";

    type Calls = Arc<Mutex<Vec<String>>>;

    /// A herdr answering each command, named by its first two words, and the calls it got.
    fn herdr(answers: Vec<(&'static str, Result<Value, Refusal>)>) -> (Herdr<MockCli>, Calls) {
        let calls = Calls::default();
        let seen = Arc::clone(&calls);
        let mut cli = MockCli::new();
        cli.expect_run().returning(move |args| {
            seen.lock().unwrap().push(args.join(" "));
            let answer = answers
                .iter()
                .find(|(command, _)| *command == args[..2].join(" "))
                .map_or(Ok(Value::Null), |(_, answer)| answer.clone());
            Box::pin(async { answer })
        });
        (Herdr::with(cli), calls)
    }

    fn topic(scope: &str, name: &str) -> Group {
        Group {
            scope: scope.to_owned(),
            name: name.to_owned(),
        }
    }

    fn launch() -> Launch {
        Launch {
            session: ID.to_owned(),
            agent: AgentKind::ClaudeCode,
            topic: Some(topic("", "SBOM")),
            title: "shared CI".to_owned(),
            directory: "/work".to_owned(),
            model: None,
            start: Start::Resume,
        }
    }

    fn workspaces(labels: &[&str]) -> Value {
        let list: Vec<_> = labels
            .iter()
            .map(|l| json!({"label": l, "workspace_id": format!("w-{l}")}))
            .collect();
        json!({ "workspaces": list })
    }

    fn created() -> Value {
        json!({"tab": {"tab_id": "t9"}, "root_pane": {"pane_id": "p9"}})
    }

    fn agent(status: &str, name: Option<&str>, session: Option<&str>) -> Value {
        json!({"agents": [{
            "pane_id": "p1",
            "tab_id": "t1",
            "workspace_id": "w-Docs",
            "focused": status == "working",
            "cwd": "/work",
            "terminal_title_stripped": "Fix the CI",
            "agent": "claude",
            "agent_status": status,
            "name": name,
            "agent_session": session.map(|value| json!({"value": value})),
        }]})
    }

    #[tokio::test]
    async fn opens_a_session_in_the_workspace_of_its_topic() {
        let (herdr, calls) = herdr(vec![
            ("workspace list", Ok(workspaces(&["Docs", "SBOM"]))),
            ("tab create", Ok(created())),
        ]);

        let opened = herdr.open(launch()).await;

        assert_eq!(opened, Ok(Opened::Ready));
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "workspace list".to_owned(),
                "tab create --workspace w-SBOM --cwd /work --label shared CI --no-focus".to_owned(),
                format!(
                    "agent start {NAME} --kind claude --pane p9 --timeout 60000 -- --resume {ID}"
                ),
            ]
        );
    }

    #[tokio::test]
    async fn creates_the_workspace_of_a_topic_that_has_none() {
        let (herdr, calls) = herdr(vec![
            ("workspace list", Ok(workspaces(&["Docs"]))),
            ("workspace create", Ok(created())),
        ]);

        herdr.open(launch()).await.unwrap();

        assert_eq!(
            calls.lock().unwrap()[1..3],
            [
                "workspace create --cwd /work --label SBOM --no-focus",
                "tab rename t9 shared CI",
            ]
        );
    }

    #[tokio::test]
    async fn starts_a_new_session_with_its_model() {
        let (herdr, calls) = herdr(vec![
            ("workspace list", Ok(workspaces(&["SBOM"]))),
            ("tab create", Ok(created())),
        ]);
        let new = Launch {
            model: Some("opus".to_owned()),
            start: Start::New,
            ..launch()
        };

        herdr.open(new).await.unwrap();

        let start = calls.lock().unwrap()[2].clone();
        assert!(
            start.ends_with(&format!("-- --session-id {ID} --model opus")),
            "{start}"
        );
    }

    #[tokio::test]
    async fn an_agent_blocked_at_startup_needs_the_user() {
        let (herdr, _) = herdr(vec![
            ("workspace list", Ok(workspaces(&["SBOM"]))),
            ("tab create", Ok(created())),
            (
                "agent start",
                Err(Refusal::new("agent_not_ready", &"blocked")),
            ),
        ]);

        let opened = herdr.open(launch()).await;

        assert_eq!(opened, Ok(Opened::NeedsUser));
    }

    #[tokio::test]
    async fn a_session_that_does_not_start_leaves_no_tab_behind() {
        let (herdr, calls) = herdr(vec![
            ("workspace list", Ok(workspaces(&["SBOM"]))),
            ("tab create", Ok(created())),
            ("agent start", Err(Refusal::new("timeout", &"timed out"))),
        ]);

        let opened = herdr.open(launch()).await;

        assert_eq!(opened, Err(BackendError::Failed));
        assert_eq!(calls.lock().unwrap().last().unwrap(), "pane close p9");
    }

    #[tokio::test]
    async fn reads_the_state_of_a_session_by_its_id_or_by_the_name_fil_gave_it() {
        let cases = [
            ("working", None, Some(ID), SessionState::Working),
            ("idle", Some(NAME), None, SessionState::Waiting),
            ("done", Some("mine"), Some(ID), SessionState::Waiting),
            ("blocked", Some(NAME), None, SessionState::NeedsUser),
            ("unknown", None, Some(ID), SessionState::Unknown),
            ("idle", Some("mine"), Some("other"), SessionState::Closed),
        ];
        for (status, name, session, expected) in cases {
            let (herdr, _) = herdr(vec![("agent list", Ok(agent(status, name, session)))]);

            let states = herdr.states(vec![ID.to_owned()]).await.unwrap();

            assert_eq!(states[ID], expected, "{status} {name:?} {session:?}");
        }
    }

    #[tokio::test]
    async fn lists_open_sessions_by_the_title_the_user_reads() {
        let cases = [("shared CI", "shared CI"), ("3", "Fix the CI")];
        for (label, expected) in cases {
            let tabs = json!({"tabs": [{"tab_id": "t1", "label": label}]});
            let (herdr, _) = herdr(vec![
                ("agent list", Ok(agent("idle", None, Some(ID)))),
                ("tab list", Ok(tabs)),
            ]);

            let sessions = herdr.sessions().await.unwrap();

            assert_eq!(
                sessions,
                [OpenSession {
                    id: ID.to_owned(),
                    agent: AgentKind::ClaudeCode,
                    title: Some(expected.to_owned()),
                    directory: "/work".to_owned(),
                    state: SessionState::Waiting,
                }],
                "{label}"
            );
        }
    }

    const PI_FREE: &str = "────\n\u{1b}[7m \u{1b}[0m\n────\n/work";

    /// The path is what Pi tells herdr, and holds the id.
    fn pi_agent(title: &str) -> Value {
        let mut listed = agent("idle", None, None);
        listed["agents"][0]["agent"] = json!("pi");
        listed["agents"][0]["terminal_title_stripped"] = json!(title);
        listed["agents"][0]["agent_session"] = json!({
            "kind": "path",
            "value": format!("/pi/sessions/--work--/2026-12-28T10-04-45-021Z_{ID}.jsonl"),
        });
        listed
    }

    fn herdr_showing(
        screen: &'static str,
        answers: Vec<(&'static str, Result<Value, Refusal>)>,
    ) -> (Herdr<MockCli>, Calls) {
        let (mut herdr, calls) = herdr(answers);
        herdr
            .cli
            .expect_text()
            .returning(move |_| Box::pin(async move { Ok(screen.to_owned()) }));
        (herdr, calls)
    }

    async fn pi_opened_on(screen: &'static str) -> (Outcome<Opened>, Vec<String>) {
        let (herdr, calls) = herdr_showing(
            screen,
            vec![
                ("workspace list", Ok(workspaces(&["SBOM"]))),
                ("tab create", Ok(created())),
            ],
        );
        let pi = Launch {
            agent: AgentKind::Pi,
            ..launch()
        };
        let opened = herdr.open(pi).await;
        let calls = calls.lock().unwrap().clone();
        (opened, calls)
    }

    #[tokio::test]
    async fn reopens_a_pi_session_with_pi_and_its_conversation() {
        let (opened, calls) = pi_opened_on(PI_FREE).await;

        assert_eq!(opened, Ok(Opened::Ready));
        assert_eq!(
            calls[2],
            format!("agent start {NAME} --kind pi --pane p9 --timeout 60000 -- --session-id {ID}")
        );
    }

    #[tokio::test]
    async fn pi_asking_to_trust_its_directory_needs_the_user() {
        let (opened, _) = pi_opened_on("────\n Trust project folder?\n → Trust\n────").await;

        assert_eq!(opened, Ok(Opened::NeedsUser));
    }

    #[tokio::test]
    async fn lists_a_pi_session_by_the_name_it_was_given() {
        let cases = [
            ("π - work", None),
            ("π - Fix - CI - work", Some("Fix - CI")),
        ];
        for (title, expected) in cases {
            let tabs = json!({"tabs": [{"tab_id": "t1", "label": "3"}]});
            let (herdr, _) = herdr(vec![
                ("agent list", Ok(pi_agent(title))),
                ("tab list", Ok(tabs)),
            ]);

            let sessions = herdr.sessions().await.unwrap();

            assert_eq!(
                sessions,
                [OpenSession {
                    id: ID.to_owned(),
                    agent: AgentKind::Pi,
                    title: expected.map(ToOwned::to_owned),
                    directory: "/work".to_owned(),
                    state: SessionState::Waiting,
                }],
                "{title}"
            );
        }
    }

    fn pi_agent_on_windows(title: &str) -> Value {
        let mut listed = pi_agent(title);
        listed["agents"][0]["cwd"] = json!(r"C:\Users\me\work");
        listed["agents"][0]["agent_session"]["value"] = json!(format!(
            r"C:\Users\me\.pi\agent\sessions\--C--Users-me-work--\2026-12-28T10-04-45-021Z_{ID}.jsonl"
        ));
        listed
    }

    #[tokio::test]
    async fn moves_a_pi_session_on_windows_to_the_workspace_of_its_topic() {
        let (herdr, calls) = herdr(vec![
            ("agent list", Ok(pi_agent_on_windows("π - work"))),
            ("workspace list", Ok(workspaces(&["Docs", "SBOM"]))),
        ]);

        let placed = herdr
            .place(ID.to_owned(), topic("", "SBOM"), "shared CI".to_owned())
            .await;

        assert_eq!(placed, Ok(Placed::WithTopic));
        assert_eq!(
            calls.lock().unwrap()[2..],
            ["pane move p1 --new-tab --workspace w-SBOM --label shared CI --no-focus"]
        );
    }

    #[tokio::test]
    async fn lists_a_pi_session_on_windows_by_the_name_it_was_given() {
        let tabs = json!({"tabs": [{"tab_id": "t1", "label": "3"}]});
        let (herdr, _) = herdr(vec![
            ("agent list", Ok(pi_agent_on_windows("π - Fix CI - work"))),
            ("tab list", Ok(tabs)),
        ]);

        let sessions = herdr.sessions().await.unwrap();

        assert_eq!(sessions[0].title.as_deref(), Some("Fix CI"));
    }

    #[tokio::test]
    async fn reads_the_state_of_a_pi_session() {
        let (herdr, _) = herdr(vec![("agent list", Ok(pi_agent("π - work")))]);

        let states = herdr.states(vec![ID.to_owned()]).await.unwrap();

        assert_eq!(states[ID], SessionState::Waiting);
    }

    #[tokio::test]
    async fn a_message_reaches_a_pi_session() {
        let (herdr, calls) = herdr_showing(PI_FREE, vec![("agent list", Ok(pi_agent("π - work")))]);

        let told = herdr.tell(ID.to_owned(), "hello".to_owned()).await;

        assert_eq!(told, Ok(Told::Delivered));
        assert_eq!(
            *calls.lock().unwrap(),
            ["agent list", "agent prompt p1 hello"]
        );
    }

    #[tokio::test]
    async fn a_message_leaves_a_draft_in_pi_untouched() {
        let screen = "────\nmy draft\u{1b}[7m \u{1b}[0m\n────\n/work";
        let (herdr, calls) = herdr_showing(screen, vec![("agent list", Ok(pi_agent("π - work")))]);

        let told = herdr.tell(ID.to_owned(), "hello".to_owned()).await;

        assert_eq!(told, Ok(Told::UserWriting));
        assert_eq!(*calls.lock().unwrap(), ["agent list"]);
    }

    async fn placed_in(name: &str, status: &str) -> (Outcome<Placed>, Vec<String>) {
        let (herdr, calls) = herdr(vec![
            ("agent list", Ok(agent(status, None, Some(ID)))),
            ("workspace list", Ok(workspaces(&["Docs", "SBOM"]))),
        ]);
        let placed = herdr
            .place(ID.to_owned(), topic("", name), "shared CI".to_owned())
            .await;
        let calls = calls.lock().unwrap()[2..].to_vec();
        (placed, calls)
    }

    #[tokio::test]
    async fn moves_a_session_to_the_workspace_of_its_topic() {
        let (placed, calls) = placed_in("SBOM", "idle").await;

        assert_eq!(placed, Ok(Placed::WithTopic));
        assert_eq!(
            calls,
            ["pane move p1 --new-tab --workspace w-SBOM --label shared CI --no-focus"]
        );
    }

    #[tokio::test]
    async fn creates_the_workspace_a_session_moves_to_and_keeps_it_in_focus() {
        let (_, calls) = placed_in("Billing", "working").await;

        assert_eq!(
            calls,
            ["pane move p1 --new-workspace --label Billing --tab-label shared CI --focus"]
        );
    }

    #[tokio::test]
    async fn a_session_already_beside_its_topic_only_gets_its_title() {
        let (_, calls) = placed_in("Docs", "idle").await;

        assert_eq!(calls, ["tab rename t1 shared CI"]);
    }

    #[tokio::test]
    async fn a_session_herdr_does_not_run_is_not_displayed() {
        let (herdr, calls) = herdr(vec![("agent list", Ok(agent("idle", None, Some("other"))))]);

        let placed = herdr
            .place(ID.to_owned(), topic("", "SBOM"), "shared CI".to_owned())
            .await;

        assert_eq!(placed, Ok(Placed::NotDisplayed));
        assert_eq!(*calls.lock().unwrap(), ["agent list"]);
    }

    async fn set_apart_from(name: &str, status: &str) -> (Outcome<bool>, Vec<String>) {
        let (herdr, calls) = herdr(vec![
            ("agent list", Ok(agent(status, None, Some(ID)))),
            ("workspace list", Ok(workspaces(&["Docs", "SBOM"]))),
        ]);
        let apart = herdr
            .set_apart(ID.to_owned(), topic("", name), "shared CI".to_owned())
            .await;
        let calls = calls.lock().unwrap()[2..].to_vec();
        (apart, calls)
    }

    #[tokio::test]
    async fn a_session_leaves_the_workspace_of_its_topic_for_one_of_its_own() {
        let (apart, calls) = set_apart_from("Docs", "idle").await;

        assert_eq!(apart, Ok(true));
        assert_eq!(
            calls,
            ["pane move p1 --new-workspace --label shared CI --tab-label shared CI --no-focus"]
        );
    }

    #[tokio::test]
    async fn the_focus_follows_a_session_set_apart_while_the_user_looks_at_it() {
        let (_, calls) = set_apart_from("Docs", "working").await;

        assert!(calls[0].ends_with(" --focus"), "{calls:?}");
    }

    #[tokio::test]
    async fn a_session_the_user_already_moved_away_from_its_topic_stays_there() {
        let (apart, calls) = set_apart_from("SBOM", "idle").await;

        assert_eq!(apart, Ok(true));
        assert_eq!(calls.len(), 0, "{calls:?}");
    }

    #[tokio::test]
    async fn a_session_herdr_does_not_run_is_not_set_apart() {
        let (herdr, _) = herdr(vec![("agent list", Ok(agent("idle", None, Some("other"))))]);

        let apart = herdr
            .set_apart(ID.to_owned(), topic("", "Docs"), "shared CI".to_owned())
            .await;

        assert_eq!(apart, Ok(false));
    }

    /// The names and texts a call sets, in order. It clears the others.
    fn set_by(call: &str) -> Vec<&str> {
        call.split(" --")
            .filter_map(|arg| arg.strip_prefix("token "))
            .collect()
    }

    #[tokio::test]
    async fn shows_each_pull_request_under_the_name_of_its_state() {
        let (herdr, calls) = herdr(vec![
            ("agent list", Ok(agent("idle", None, Some(ID)))),
            ("workspace list", Ok(workspaces(&["SBOM"]))),
        ]);
        let item = |text: &str, health| Item {
            text: text.to_owned(),
            health,
        };

        herdr
            .glance(Glance {
                session: ID.to_owned(),
                pull_requests: vec![
                    item("api#1", Health::Failing),
                    item("web#2", Health::Unknown),
                    item("cli#3", Health::Draft),
                ],
                topic: Some((
                    topic("", "SBOM"),
                    Some(Summary {
                        open: 3,
                        failing: 1,
                        waiting: 0,
                    }),
                )),
            })
            .await
            .unwrap();

        let calls = calls.lock().unwrap();
        assert!(calls[1].starts_with("pane report-metadata p1 "));
        assert_eq!(
            set_by(&calls[1]),
            ["pr1_failing=• api#1", "pr2=• web#2", "pr3_draft=• cli#3"]
        );
        assert!(calls[4].starts_with("workspace report-metadata w-SBOM "));
        assert_eq!(set_by(&calls[4]), ["prs=3 PRs", "prs_failing=• 1"]);
    }

    #[tokio::test]
    async fn clears_what_no_longer_is() {
        let (herdr, calls) = herdr(vec![("agent list", Ok(agent("idle", None, Some(ID))))]);

        herdr
            .glance(Glance {
                session: ID.to_owned(),
                pull_requests: Vec::new(),
                topic: None,
            })
            .await
            .unwrap();

        let calls = calls.lock().unwrap();
        let cleared = calls[1..]
            .iter()
            .map(|call| call.matches("--clear-token ").count());
        assert_eq!(cleared.collect::<Vec<_>>(), [TOKENS_PER_REPORT, 9]);
    }

    async fn told(screens: &[&str]) -> (Outcome<Told>, Vec<String>) {
        let calls = Calls::default();
        let mut cli = MockCli::new();
        let seen = Arc::clone(&calls);
        cli.expect_run().returning(move |args| {
            seen.lock().unwrap().push(args.join(" "));
            Box::pin(async { Ok(agent("idle", None, Some(ID))) })
        });
        let mut screens: Vec<_> = screens
            .iter()
            .map(|input| format!("────\n{input}\n────"))
            .collect();
        cli.expect_text().returning(move |_| {
            let screen = if screens.len() > 1 {
                screens.remove(0)
            } else {
                screens[0].clone()
            };
            Box::pin(async { Ok(screen) })
        });

        let told = Herdr::with(cli)
            .tell(ID.to_owned(), "hello".to_owned())
            .await;

        let calls = calls.lock().unwrap().clone();
        (told, calls)
    }

    #[tokio::test]
    async fn a_message_leaves_the_draft_of_the_user_aside() {
        let (told, calls) = told(&["❯ my draft", "❯ my draft", "❯"]).await;

        assert_eq!(told, Ok(Told::Delivered));
        assert_eq!(
            calls,
            [
                "agent list",
                "pane send-keys p1 ctrl+s",
                "agent prompt p1 hello"
            ]
        );
    }

    #[tokio::test]
    async fn a_message_to_an_empty_input_box_brings_no_former_draft_back() {
        let (told, calls) = told(&["❯"]).await;

        assert_eq!(told, Ok(Told::Delivered));
        assert_eq!(calls, ["agent list", "agent prompt p1 hello"]);
    }

    #[tokio::test]
    async fn a_message_does_not_join_what_cannot_be_set_aside() {
        let (told, calls) = told(&["! ls"]).await;

        assert_eq!(told, Ok(Told::UserWriting));
        assert_eq!(calls, ["agent list"]);
    }

    #[test]
    fn a_silent_success_is_not_a_failure() {
        let answer = parse(true, b"\n", b"");

        assert_eq!(answer, Ok(Value::Null));
    }

    #[tokio::test]
    async fn closes_only_the_pane_of_the_session() {
        let (herdr, calls) = herdr(vec![("agent list", Ok(agent("idle", None, Some(ID))))]);

        herdr.close(ID.to_owned()).await.unwrap();

        assert_eq!(calls.lock().unwrap()[1..], ["pane close p1"]);
    }

    #[tokio::test]
    async fn a_message_starting_with_a_dash_is_not_an_option() {
        let (herdr, calls) = herdr(vec![("agent list", Ok(agent("idle", None, Some(ID))))]);

        herdr
            .send(ID.to_owned(), "- first".to_owned())
            .await
            .unwrap();

        assert!(calls.lock().unwrap()[1].starts_with("agent prompt p1  - first --wait"));
    }

    #[tokio::test]
    async fn a_stopped_server_is_unavailable() {
        let refusal = Refusal::new("server_not_running", &"no herdr server is running");
        let (herdr, _) = herdr(vec![("agent list", Err(refusal))]);

        let result = herdr.states(vec![ID.to_owned()]).await;

        assert_eq!(result, Err(BackendError::Unavailable));
    }

    #[test]
    fn reads_the_refusal_herdr_prints_on_stderr() {
        let stderr = br#"{"error":{"code":"agent_not_found","message":"no"},"id":"cli"}"#;

        let result = parse(false, b"", stderr);

        assert_eq!(result, Err(Refusal::new("agent_not_found", &"no")));
    }

    #[test]
    fn an_answer_that_is_not_json_is_a_refusal() {
        let result = parse(false, b"", b"unknown option: x");

        assert_eq!(
            result,
            Err(Refusal::new("unreadable", &"unknown option: x"))
        );
    }

    fn marked(listed: &[(&str, &str, Option<&str>)]) -> Value {
        let list: Vec<_> = listed
            .iter()
            .map(|(id, label, scope)| {
                let tokens = scope.map(|scope| json!({"fil_scope": scope}));
                json!({"workspace_id": id, "label": label, "tokens": tokens})
            })
            .collect();
        json!({ "workspaces": list })
    }

    #[tokio::test]
    async fn topics_of_the_same_name_keep_a_workspace_each() {
        let cases = [
            (
                vec![("w1", "SBOM", Some("home")), ("w2", "SBOM", Some("work"))],
                Some("w2"),
            ),
            (vec![("w1", "SBOM", Some("home"))], None),
            (
                vec![("w1", "SBOM", None), ("w2", "SBOM", Some("work"))],
                Some("w2"),
            ),
        ];
        for (listed, expected) in cases {
            let (herdr, calls) = herdr(vec![("workspace list", Ok(marked(&listed)))]);

            let found = herdr.workspace_of(&topic("work", "SBOM"), &[]).await;

            assert_eq!(found, Ok(expected.map(ToOwned::to_owned)), "{listed:?}");
            assert_eq!(calls.lock().unwrap().len(), 1, "{listed:?}");
        }
    }

    #[tokio::test]
    async fn a_topic_without_a_scope_leaves_those_of_a_scope_alone() {
        let listed = marked(&[("w1", "SBOM", Some("work"))]);
        let (herdr, _) = herdr(vec![("workspace list", Ok(listed))]);

        let found = herdr.workspace_of(&topic("", "SBOM"), &["w1"]).await;

        assert_eq!(found, Ok(None));
    }

    #[tokio::test]
    async fn an_unmarked_workspace_goes_to_the_topic_of_the_session_in_it() {
        let listed = marked(&[("w1", "SBOM", None), ("w2", "SBOM", None)]);
        let (herdr, calls) = herdr(vec![("workspace list", Ok(listed))]);

        let found = herdr.workspace_of(&topic("work", "SBOM"), &["w2"]).await;

        assert_eq!(found, Ok(Some("w2".to_owned())));
        assert_eq!(
            calls.lock().unwrap()[1],
            "workspace report-metadata w2 --source fil --token fil_scope=work"
        );
    }

    #[tokio::test]
    async fn a_new_workspace_carries_the_name_of_the_topic_and_a_mark_of_its_scope() {
        let mut answer = created();
        answer["workspace"] = json!({"workspace_id": "w9"});
        let (herdr, calls) = herdr(vec![
            ("workspace list", Ok(workspaces(&[]))),
            ("workspace create", Ok(answer)),
        ]);
        let scoped = Launch {
            topic: Some(topic("work", "SBOM")),
            ..launch()
        };

        herdr.open(scoped).await.unwrap();

        let calls = calls.lock().unwrap();
        assert_eq!(
            calls[1],
            "workspace create --cwd /work --label SBOM --no-focus"
        );
        assert_eq!(
            calls[3],
            "workspace report-metadata w9 --source fil --token fil_scope=work"
        );
    }

    async fn renamed(listed: Value) -> (Outcome<Renamed>, Vec<String>) {
        let (herdr, calls) = herdr(vec![
            ("agent list", Ok(agent("working", None, Some(ID)))),
            ("workspace list", Ok(listed)),
        ]);
        let renamed = herdr
            .rename(
                topic("", "SBOM"),
                "Supply chain".to_owned(),
                vec![ID.to_owned()],
            )
            .await;
        let calls = calls.lock().unwrap()[2..].to_vec();
        (renamed, calls)
    }

    #[tokio::test]
    async fn the_workspace_where_the_sessions_of_a_topic_are_follows_its_name() {
        let listed = marked(&[("w1", "SBOM", None), ("w-Docs", "SBOM", None)]);

        let (renamed, calls) = renamed(listed).await;

        assert_eq!(renamed, Ok(Renamed::Shown));
        assert_eq!(calls, ["workspace rename w-Docs Supply chain"]);
    }

    #[tokio::test]
    async fn a_workspace_the_user_named_keeps_its_name() {
        let (renamed, calls) = renamed(marked(&[("w-Docs", "mine", None)])).await;

        assert_eq!(renamed, Ok(Renamed::NotDisplayed));
        assert_eq!(calls, [""; 0]);
    }

    #[tokio::test]
    async fn names_only_a_tab_nobody_named() {
        let renamed = |title: &str| Some(format!("tab rename t1 {title}"));
        let cases = [
            ("2", Some("shared CI"), true, renamed("shared CI")),
            ("2", None, true, renamed("Fix the CI")),
            ("mine", Some("shared CI"), true, None),
        ];
        for (label, title, expected, rename) in cases {
            let tabs = json!({"tabs": [{"tab_id": "t1", "label": label}]});
            let (herdr, calls) = herdr(vec![
                ("agent list", Ok(agent("idle", None, Some(ID)))),
                ("tab list", Ok(tabs)),
            ]);

            let named = herdr
                .name(ID.to_owned(), title.map(ToOwned::to_owned))
                .await;

            assert_eq!(named, Ok(expected), "{label} {title:?}");
            assert_eq!(
                calls.lock().unwrap().get(2),
                rename.as_ref(),
                "{label} {title:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_session_that_says_nothing_yet_is_not_named() {
        let mut listed = agent("idle", None, Some(ID));
        listed["agents"][0]["terminal_title_stripped"] = json!("Claude Code");
        let tabs = json!({"tabs": [{"tab_id": "t1", "label": "2"}]});
        let (herdr, calls) = herdr(vec![("agent list", Ok(listed)), ("tab list", Ok(tabs))]);

        let named = herdr.name(ID.to_owned(), None).await;

        assert_eq!(named, Ok(false));
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn the_current_session_is_the_one_in_the_pane_of_the_server() {
        let cases = [
            (json!({"kind": "id", "value": ID}), Some(ID.to_owned())),
            (Value::Null, None),
        ];
        for (session, expected) in cases {
            let case = session.to_string();
            let answer = json!({"pane": {"agent_session": session}});
            let (herdr, calls) = herdr(vec![("pane get", Ok(answer))]);
            let herdr = Herdr {
                pane: Some("p1".to_owned()),
                ..herdr
            };

            let current = herdr.current().await;

            assert_eq!(current, Ok(expected), "{case}");
            assert_eq!(*calls.lock().unwrap(), ["pane get p1"], "{case}");
        }
    }

    #[tokio::test]
    async fn no_session_is_current_outside_herdr() {
        let (herdr, calls) = herdr(vec![]);

        let current = herdr.current().await;

        assert_eq!(current, Ok(None));
        assert_eq!(calls.lock().unwrap().len(), 0);
    }
}
