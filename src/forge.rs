//! Where pull requests live, and what fil reads of them. Nothing of it is stored: a copy would be
//! out of date by the next look at the topic.

use std::collections::HashMap;
use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::pull_request::PullRequestUrl;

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
    pub conflicts: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("gh did not run: {0}")]
    NotRun(#[from] std::io::Error),
    #[error("gh took too long")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("gh gave no pull request: {0}")]
    Unreadable(String),
}

#[cfg_attr(test, mockall::automock)]
pub trait Forge: Send + Sync {
    /// Each of `urls` that can be read.
    fn pull_requests(
        &self,
        urls: Vec<PullRequestUrl>,
    ) -> impl Future<Output = Result<HashMap<PullRequestUrl, PullRequest>, ForgeError>> + Send;
}

/// GitHub, through the `gh` command and the account it is signed in to.
pub struct GitHub;

impl Forge for GitHub {
    async fn pull_requests(
        &self,
        urls: Vec<PullRequestUrl>,
    ) -> Result<HashMap<PullRequestUrl, PullRequest>, ForgeError> {
        let urls: Vec<_> = urls
            .into_iter()
            .filter(PullRequestUrl::is_on_github)
            .collect();
        if urls.is_empty() {
            return Ok(HashMap::new());
        }
        let mut gh = Command::new("gh");
        gh.args(["api", "graphql", "--hostname", "github.com"])
            .arg("-f")
            .arg(format!("query={}", query(urls.len())))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        for (at, url) in urls.iter().enumerate() {
            gh.arg("-f").arg(format!("u{at}={url}"));
        }
        let output = tokio::time::timeout(TIMEOUT, gh.output()).await??;
        tracing::debug!(count = urls.len(), status = %output.status, "GitHub read");
        // gh fails when a single one is out of reach, and still prints the others.
        parse(urls, &output.stdout)
            .ok_or_else(|| ForgeError::Unreadable(String::from_utf8_lossy(&output.stderr).into()))
    }
}

fn query(count: usize) -> String {
    let variables: Vec<_> = (0..count).map(|at| format!("$u{at}: URI!")).collect();
    let fields: Vec<_> = (0..count)
        .map(|at| format!("p{at}: resource(url: $u{at}) {{ ...pullRequest }}"))
        .collect();
    format!(
        "query({}) {{ {} }} \
         fragment pullRequest on PullRequest {{ title state isDraft reviewDecision mergeable \
         commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }}",
        variables.join(", "),
        fields.join(" ")
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    title: String,
    state: String,
    is_draft: bool,
    review_decision: Option<String>,
    mergeable: String,
    commits: serde_json::Value,
}

impl From<Node> for PullRequest {
    fn from(node: Node) -> Self {
        let state = match node.state.as_str() {
            "OPEN" if node.is_draft => PullRequestState::Draft,
            "OPEN" => PullRequestState::Open,
            "MERGED" => PullRequestState::Merged,
            "CLOSED" => PullRequestState::Closed,
            _ => PullRequestState::Unknown,
        };
        let pending = matches!(state, PullRequestState::Draft | PullRequestState::Open);
        let checks = node
            .commits
            .pointer("/nodes/0/commit/statusCheckRollup/state")
            .and_then(serde_json::Value::as_str)
            .and_then(|checks| match checks {
                "SUCCESS" => Some(Checks::Passing),
                "FAILURE" | "ERROR" => Some(Checks::Failing),
                "PENDING" | "EXPECTED" => Some(Checks::Pending),
                _ => None,
            });
        let review = node
            .review_decision
            .and_then(|review| match review.as_str() {
                "APPROVED" => Some(Review::Approved),
                "CHANGES_REQUESTED" => Some(Review::ChangesRequested),
                "REVIEW_REQUIRED" => Some(Review::Required),
                _ => None,
            });
        Self {
            title: node.title,
            state,
            checks: checks.filter(|_| pending),
            review: review.filter(|_| pending),
            conflicts: pending && node.mergeable == "CONFLICTING",
        }
    }
}

fn parse(urls: Vec<PullRequestUrl>, answer: &[u8]) -> Option<HashMap<PullRequestUrl, PullRequest>> {
    let mut answer: serde_json::Value = serde_json::from_slice(answer).ok()?;
    let data = answer.get_mut("data")?.as_object_mut()?;
    Some(
        urls.into_iter()
            .enumerate()
            .filter_map(|(at, url)| {
                let node = data.remove(&format!("p{at}"))?;
                Some((url, serde_json::from_value::<Node>(node).ok()?.into()))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn url(number: usize) -> PullRequestUrl {
        PullRequestUrl::parse(&format!("https://github.com/o/r/pull/{number}")).unwrap()
    }

    fn node(state: &str, draft: bool, checks: &str) -> Value {
        json!({
            "title": "ship it",
            "state": state,
            "isDraft": draft,
            "reviewDecision": "CHANGES_REQUESTED",
            "mergeable": "CONFLICTING",
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": checks}}}]},
        })
    }

    fn read(node: &Value) -> PullRequest {
        let answer = json!({"data": {"p0": node}}).to_string();
        parse(vec![url(1)], answer.as_bytes())
            .unwrap()
            .remove(&url(1))
            .unwrap()
    }

    #[test]
    fn an_open_pull_request_says_what_holds_it() {
        let pull_request = read(&node("OPEN", false, "FAILURE"));

        assert_eq!(
            pull_request,
            PullRequest {
                title: "ship it".to_owned(),
                state: PullRequestState::Open,
                checks: Some(Checks::Failing),
                review: Some(Review::ChangesRequested),
                conflicts: true,
            }
        );
    }

    #[test]
    fn nothing_holds_a_merged_pull_request() {
        let merged = read(&node("MERGED", false, "FAILURE"));

        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!(
            (merged.checks, merged.review, merged.conflicts),
            (None, None, false)
        );
    }

    #[test]
    fn a_draft_is_not_open_for_review() {
        let draft = read(&node("OPEN", true, "PENDING"));

        assert_eq!(draft.state, PullRequestState::Draft);
        assert_eq!(draft.checks, Some(Checks::Pending));
    }

    #[test]
    fn one_out_of_reach_does_not_hide_the_others() {
        let answer = json!({
            "data": {"p0": null, "p1": node("OPEN", false, "SUCCESS")},
            "errors": [{"message": "Could not resolve"}],
        });

        let read = parse(vec![url(1), url(2)], answer.to_string().as_bytes()).unwrap();

        assert_eq!(read.keys().collect::<Vec<_>>(), [&url(2)]);
    }

    #[test]
    fn an_answer_without_data_is_unreadable() {
        let read = parse(vec![url(1)], br#"{"message":"Bad credentials"}"#);

        assert_eq!(read, None);
    }
}
