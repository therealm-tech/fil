mod backend;
mod background;
mod browse;
mod caller;
mod config;
mod forge;
mod glance;
mod hook;
mod pull_request;
mod scope;
mod server;
mod store;
mod topic;

use std::io;
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use rmcp::ServiceExt;
use rmcp::service::ServerInitializeError;
use tokio::task::JoinError;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::ParseError;

use crate::backend::herdr::Herdr;
use crate::backend::herdr_core::HerdrCore;
use crate::backend::{Backend, BackendError, Detached};
use crate::caller::Caller;
use crate::config::{BackendKind, Cli, Command, LogFormat, McpArgs, NoHome};
use crate::forge::Forges;
use crate::hook::{Event, ToolUse};
use crate::scope::Scopes;
use crate::server::TopicServer;
use crate::store::{Store, StoreError};

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("the log filter is invalid: {0}")]
    LogFilter(#[from] ParseError),
    #[error(transparent)]
    NoHome(#[from] NoHome),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("the current directory could not be read: {0}")]
    Directory(io::Error),
    #[error("the hook input could not be read: {0}")]
    Input(io::Error),
    #[error("the hook input is not what Claude Code sends: {0}")]
    Event(#[from] serde_json::Error),
    #[error("the session could not be recorded: {0}")]
    Session(#[from] BackendError),
    #[error("the terminal could not be used: {0}")]
    Terminal(io::Error),
    #[error("the MCP client did not connect: {0}")]
    Connection(#[from] Box<ServerInitializeError>),
    #[error("the MCP server stopped: {0}")]
    Server(#[from] JoinError),
    #[error("signals could not be listened to: {0}")]
    Signal(io::Error),
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match init_logs(&cli) {
        Ok(()) => run(cli).await,
        Err(error) => Err(error.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn init_logs(cli: &Cli) -> Result<(), ParseError> {
    let logs = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(&cli.log_filter)?)
        .with_writer(io::stderr);
    match cli.log_format {
        LogFormat::Text => logs.init(),
        LogFormat::Json => logs.json().init(),
    }
    Ok(())
}

async fn run(cli: Cli) -> Result<(), Error> {
    let database = cli.database_path()?;
    match cli.command {
        Command::Mcp(args) => {
            let store = Store::open(&database).await?;
            match cli.backend {
                BackendKind::None => serve_mcp(store, Detached, args).await,
                BackendKind::Herdr => {
                    let herdr = Herdr::new(args.herdr_pane.clone());
                    serve_mcp(store, herdr, args).await
                }
                BackendKind::HerdrCore => {
                    let herdr_core = HerdrCore::new(args.herdr_core_terminal.clone());
                    serve_mcp(store, herdr_core, args).await
                }
            }
        }
        Command::Hook(args) => {
            let input = io::read_to_string(io::stdin()).map_err(Error::Input)?;
            match (serde_json::from_str(&input)?, cli.backend) {
                (Event::PostToolUse(tool_use) | Event::PostToolUseFailure(tool_use), _) => {
                    record(&database, &tool_use).await
                }
                (Event::SessionStart { session_id }, BackendKind::HerdrCore) => {
                    let herdr_core = HerdrCore::new(args.herdr_core_terminal);
                    Ok(herdr_core.started(&session_id).await?)
                }
                _ => Ok(()),
            }
        }
        Command::Browse(args) => {
            let session = match cli.backend {
                BackendKind::None => Err(BackendError::Unsupported),
                BackendKind::Herdr => Herdr::new(args.herdr_pane).current().await,
                BackendKind::HerdrCore => HerdrCore::new(args.herdr_core_terminal).current().await,
            };
            browse::run(&database, session)
                .await
                .map_err(Error::Terminal)
        }
    }
}

async fn record(database: &Path, tool_use: &ToolUse) -> Result<(), Error> {
    let opened = tool_use.opened();
    // The hook runs after every command: only the few that open a pull request need the database.
    let background = tool_use.background_output();
    if opened.is_empty() && background.is_none() {
        return Ok(());
    }
    let store = Store::open(database).await?;
    for url in opened {
        store.record(&url, &tool_use.session_id).await?;
        tracing::info!(%url, session = %tool_use.session_id, "pull request recorded");
    }
    if let Some(path) = background {
        store
            .follow_background_output(path, &tool_use.session_id)
            .await?;
        tracing::debug!(path, session = %tool_use.session_id, "background command followed");
    }
    Ok(())
}

async fn serve_mcp(
    store: Store,
    backend: impl Backend + 'static,
    args: McpArgs,
) -> Result<(), Error> {
    let directory = std::env::current_dir().map_err(Error::Directory)?;
    let directory = directory.display().to_string();
    tracing::debug!(session = ?args.session_id, %directory, "serving MCP");
    let caller = Caller::new(args.session_id, directory);
    tokio::spawn(background::watch(store.clone()));
    let server = TopicServer::new(store, backend, Forges, caller, Scopes::new(args.scopes));
    server.adopt().await?;
    if let Some(watch) = server.watch() {
        tokio::spawn(watch.run());
    }
    let service = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(Box::new)?;
    tokio::select! {
        reason = service.waiting() => tracing::debug!(reason = ?reason?, "client gone"),
        signal = shutdown_signal() => tracing::debug!(signal = signal.map_err(Error::Signal)?, "stopped"),
    }
    // tokio reads stdin on a blocking thread that a runtime shutdown would wait for.
    std::process::exit(0)
}

#[cfg(unix)]
async fn shutdown_signal() -> io::Result<&'static str> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(tokio::select! {
        _ = interrupt.recv() => "interrupt",
        _ = terminate.recv() => "terminate",
    })
}

#[cfg(not(unix))]
async fn shutdown_signal() -> io::Result<&'static str> {
    tokio::signal::ctrl_c().await?;
    Ok("interrupt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_database_that_cannot_be_opened_is_explained_in_words() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let database = file.path().join("fil.db");
        let cli = Cli::parse_from(["fil", "--database", database.to_str().unwrap(), "mcp"]);

        let error = run(cli).await.unwrap_err();

        let message = error.to_string();
        assert!(
            message.starts_with("the database files could not be prepared: "),
            "{message}"
        );
    }
}
