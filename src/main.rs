mod backend;
mod config;
mod server;
mod store;
mod topic;

use std::error::Error;

use clap::Parser;
use rmcp::ServiceExt;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

use crate::backend::herdr::Herdr;
use crate::backend::{Backend, Detached};
use crate::config::{BackendKind, Cli, Command, LogFormat, McpArgs};
use crate::server::{Caller, TopicServer};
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

    let store = Store::open(&cli.database_path()?).await?;
    match cli.command {
        Command::Mcp(args) => match cli.backend {
            BackendKind::None => serve_mcp(store, Detached, args).await,
            BackendKind::Herdr => serve_mcp(store, Herdr::new(), args).await,
        },
    }
}

async fn serve_mcp(
    store: Store,
    backend: impl Backend + 'static,
    args: McpArgs,
) -> Result<(), Box<dyn Error>> {
    let caller = Caller {
        session: args.session_id,
        directory: std::env::current_dir()?.display().to_string(),
    };
    tracing::debug!(session = ?caller.session, directory = %caller.directory, "serving MCP");
    let service = TopicServer::new(store, backend, caller)
        .serve(rmcp::transport::stdio())
        .await?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        reason = service.waiting() => tracing::debug!(reason = ?reason?, "client gone"),
        _ = interrupt.recv() => tracing::debug!("interrupted"),
        _ = terminate.recv() => tracing::debug!("terminated"),
    }
    // tokio reads stdin on a blocking thread that a runtime shutdown would wait for.
    std::process::exit(0)
}
