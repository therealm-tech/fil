//! Where pull requests live, and what fil reads of them. Nothing of it is stored: a copy would be
//! out of date by the next look at the topic.

use std::collections::HashMap;
use std::future::Future;
use std::process::{Output, Stdio};
use std::time::Duration;

use schemars::JsonSchema;
use serde::Serialize;
use tokio::process::Command;
use tokio::task::JoinSet;

use crate::pull_request::PullRequestUrl;

mod github;
mod gitlab;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Draft,
    Open,
    Merged,
    Closed,
    /// It could not be read: say so rather than guess.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    Passing,
    Failing,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Approved,
    ChangesRequested,
    Required,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub title: String,
    pub state: PullRequestState,
    pub checks: Option<Checks>,
    pub review: Option<Review>,
    /// `None` while the forge works it out, as after each merge into the base.
    pub conflicts: Option<bool>,
}

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("the command did not run: {0}")]
    NotRun(#[from] std::io::Error),
    #[error("the command took too long")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("the command gave no pull request: {0}")]
    Unreadable(String),
}

impl ForgeError {
    fn unreadable(output: &Output) -> Self {
        Self::Unreadable(String::from_utf8_lossy(&output.stderr).into())
    }
}

#[cfg_attr(test, mockall::automock)]
pub trait Forge: Send + Sync {
    /// Each of `urls` that can be read.
    fn pull_requests(
        &self,
        urls: Vec<PullRequestUrl>,
    ) -> impl Future<Output = HashMap<PullRequestUrl, PullRequest>> + Send;
}

/// Every forge fil can read. One that does not answer does not hide what the others say.
pub struct Forges;

impl Forge for Forges {
    async fn pull_requests(
        &self,
        urls: Vec<PullRequestUrl>,
    ) -> HashMap<PullRequestUrl, PullRequest> {
        let mut reads = JoinSet::new();
        let (on_github, others): (Vec<_>, Vec<_>) =
            urls.into_iter().partition(PullRequestUrl::is_on_github);
        if !on_github.is_empty() {
            tracing::debug!(
                host = "github.com",
                count = on_github.len(),
                "reading pull requests"
            );
            reads.spawn(github::read(on_github));
        }
        for (host, merge_requests) in gitlab::batches(others) {
            tracing::debug!(%host, count = merge_requests.len(), "reading pull requests");
            reads.spawn(gitlab::read(host, merge_requests));
        }
        let mut found = HashMap::new();
        while let Some(read) = reads.join_next().await {
            match read {
                Ok(Ok(read)) => found.extend(read),
                Ok(Err(error)) => tracing::warn!(%error, "pull requests not read"),
                Err(error) => tracing::warn!(%error, "reading pull requests stopped"),
            }
        }
        found
    }
}

async fn run(mut command: Command) -> Result<Output, ForgeError> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(TIMEOUT, command.output()).await??;
    tracing::debug!(program = ?command.as_std().get_program(), status = %output.status, "forge read");
    Ok(output)
}
