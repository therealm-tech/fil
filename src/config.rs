use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::scope::ScopeRule;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LogFormat {
    Text,
    Json,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BackendKind {
    /// Nothing: fil only keeps track of sessions
    None,
    /// The herdr server fil runs in, or its default one
    Herdr,
    /// The herdr-core fil runs in, or the default one: what Ovis and the Herdr app display
    HerdrCore,
}

/// Groups coding-agent sessions by topic
#[derive(Debug, Parser)]
#[command(version)]
pub struct Cli {
    /// `SQLite` database [default: `$XDG_DATA_HOME/fil/fil.db`, or `~/.local/share/fil/fil.db`]
    #[arg(long, env = "FIL_DATABASE", global = true)]
    database: Option<PathBuf>,

    /// `tracing` filter directive (e.g. `info`, `fil=debug,sqlx=warn`)
    ///
    /// Syntax: <https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives>
    #[arg(long, env = "FIL_LOG_FILTER", default_value = "info", global = true)]
    pub log_filter: String,

    /// Format of the logs, written to stderr
    #[arg(long, env = "FIL_LOG_FORMAT", value_enum, default_value_t = LogFormat::Text, global = true)]
    pub log_format: LogFormat,

    /// What displays the sessions, to open and close them
    #[arg(long, env = "FIL_BACKEND", value_enum, default_value_t = BackendKind::None, global = true)]
    pub backend: BackendKind,

    /// Base directory of user data
    #[arg(long, env = "XDG_DATA_HOME", hide = true, global = true)]
    data_home: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Serve the topic tools to an agent over stdio
    Mcp(McpArgs),
    /// Record the pull requests a session opens, from a Claude Code `PostToolUse` hook, and
    /// the session a herdr-core terminal runs, from a `SessionStart` hook
    Hook(HookArgs),
    /// Open a pull request of the session on screen in the browser
    Browse(BrowseArgs),
}

#[derive(Debug, Args)]
pub struct BrowseArgs {
    /// herdr pane the user looks at, which herdr sets by itself for the commands it binds to keys
    #[arg(long, env = "HERDR_ACTIVE_PANE_ID")]
    pub herdr_pane: Option<String>,

    /// herdr-core terminal of the session, which herdr-core sets by itself
    #[arg(long, env = "HC_TERMINAL_ID")]
    pub herdr_core_terminal: Option<String>,
}

#[derive(Debug, Args)]
pub struct HookArgs {
    /// herdr-core terminal the session runs in, which herdr-core sets by itself
    #[arg(long, env = "HC_TERMINAL_ID")]
    pub herdr_core_terminal: Option<String>,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Session the calling agent runs in, which Claude Code sets by itself
    #[arg(long, env = "CLAUDE_CODE_SESSION_ID")]
    pub session_id: Option<String>,

    /// herdr pane the calling agent runs in, which herdr sets by itself
    #[arg(long, env = "HERDR_PANE_ID")]
    pub herdr_pane: Option<String>,

    /// herdr-core terminal the calling agent runs in, which herdr-core sets by itself
    #[arg(long, env = "HC_TERMINAL_ID")]
    pub herdr_core_terminal: Option<String>,

    /// Directories whose topics are kept apart from the others, as `name=directory`
    ///
    /// Repeat the flag, or separate them with commas. A name may have several directories.
    #[arg(long = "scope", env = "FIL_SCOPES", value_delimiter = ',')]
    pub scopes: Vec<ScopeRule>,
}

#[derive(Debug, thiserror::Error)]
#[error("no home directory to keep the database in: set FIL_DATABASE")]
pub struct NoHome;

impl Cli {
    pub fn database_path(&self) -> Result<PathBuf, NoHome> {
        if let Some(database) = &self.database {
            return Ok(database.clone());
        }
        // The XDG specification has a relative path ignored.
        let data_home = match &self.data_home {
            Some(path) if path.is_absolute() => path.clone(),
            _ => std::env::home_dir().ok_or(NoHome)?.join(".local/share"),
        };
        Ok(data_home.join("fil/fil.db"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::scope::testing::rule;

    #[test]
    fn an_explicit_database_wins_over_the_data_directory() {
        let cli = Cli::parse_from(["fil", "--data-home=/data", "--database=/tmp/a.db", "mcp"]);

        let path = cli.database_path().unwrap();

        assert_eq!(path, Path::new("/tmp/a.db"));
    }

    #[test]
    fn scopes_are_separated_by_commas() {
        let scopes = [rule("work", "/src"), rule("home", "/perso")].join(",");

        let cli = Cli::parse_from(["fil", "mcp", "--scope", &scopes]);

        let Command::Mcp(args) = cli.command else {
            panic!("not the mcp command");
        };
        assert_eq!(args.scopes.len(), 2);
    }

    #[test]
    fn a_relative_data_directory_is_ignored() {
        let mut cli = Cli::parse_from(["fil", "--data-home=data", "mcp"]);
        cli.database = None;

        let path = cli.database_path().unwrap();

        assert!(path.ends_with(".local/share/fil/fil.db"), "{path:?}");
    }
}
