mod backend;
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

use std::error::Error;
use std::path::Path;

use clap::Parser;
use rmcp::ServiceExt;
use tracing_subscriber::EnvFilter;

use crate::backend::herdr::Herdr;
use crate::backend::{Backend, BackendError, Detached};
use crate::caller::Caller;
use crate::config::{BackendKind, Cli, Command, LogFormat, McpArgs};
use crate::forge::Forges;
use crate::hook::ToolUse;
use crate::scope::Scopes;
use crate::server::TopicServer;
use crate::store::Store;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let logs = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(&cli.log_filter)?)
        .with_writer(std::io::stderr);
    match cli.log_format {
        LogFormat::Text => logs.init(),
        LogFormat::Json => logs.json().init(),
    }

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
            }
        }
        Command::Hook => record(&database).await,
        Command::Browse(args) => {
            let session = match cli.backend {
                BackendKind::None => Err(BackendError::Unsupported),
                BackendKind::Herdr => Herdr::new(args.herdr_pane).current().await,
            };
            Ok(browse::run(&database, session).await?)
        }
    }
}

async fn record(database: &Path) -> Result<(), Box<dyn Error>> {
    let tool_use: ToolUse = serde_json::from_str(&std::io::read_to_string(std::io::stdin())?)?;
    let opened = tool_use.opened();
    // The hook runs after every command: only the few that open a pull request need the database.
    if opened.is_empty() {
        return Ok(());
    }
    let store = Store::open(database).await?;
    for url in opened {
        store.record(&url, &tool_use.session_id).await?;
        tracing::info!(%url, session = %tool_use.session_id, "pull request recorded");
    }
    Ok(())
}

async fn serve_mcp(
    store: Store,
    backend: impl Backend + 'static,
    args: McpArgs,
) -> Result<(), Box<dyn Error>> {
    let directory = std::env::current_dir()?.display().to_string();
    tracing::debug!(session = ?args.session_id, %directory, "serving MCP");
    let caller = Caller::new(args.session_id, directory);
    let server = TopicServer::new(store, backend, Forges, caller, Scopes::new(args.scopes));
    server.adopt().await?;
    if let Some(watch) = server.watch() {
        tokio::spawn(watch.run());
    }
    let service = server.serve(rmcp::transport::stdio()).await?;
    tokio::select! {
        reason = service.waiting() => tracing::debug!(reason = ?reason?, "client gone"),
        signal = shutdown_signal() => tracing::debug!(signal = signal?, "stopped"),
    }
    // tokio reads stdin on a blocking thread that a runtime shutdown would wait for.
    std::process::exit(0)
}

#[cfg(unix)]
async fn shutdown_signal() -> std::io::Result<&'static str> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(tokio::select! {
        _ = interrupt.recv() => "interrupt",
        _ = terminate.recv() => "terminate",
    })
}

#[cfg(not(unix))]
async fn shutdown_signal() -> std::io::Result<&'static str> {
    tokio::signal::ctrl_c().await?;
    Ok("interrupt")
}
