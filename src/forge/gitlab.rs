//! GitLab, gitlab.com or any other instance, through the `glab` command and the account it is signed
//! in to there.

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use tokio::process::Command;

use super::{Checks, ForgeError, PullRequest, PullRequestState, Review, run};
use crate::pull_request::{MergeRequest, PullRequestUrl};

/// GitLab refuses a query that asks for too much at once.
const BATCH: usize = 10;

type Batch = Vec<(PullRequestUrl, MergeRequest)>;

/// What to ask each host for, one query at a time.
pub fn batches(urls: Vec<PullRequestUrl>) -> Vec<(String, Batch)> {
    let mut hosts: BTreeMap<String, Batch> = BTreeMap::new();
    for url in urls {
        if let Some(merge_request) = url.merge_request() {
            let host = merge_request.host.clone();
            hosts.entry(host).or_default().push((url, merge_request));
        }
    }
    hosts
        .into_iter()
        .flat_map(|(host, all)| {
            all.chunks(BATCH)
                .map(|batch| (host.clone(), batch.to_vec()))
                .collect::<Vec<_>>()
        })
        .collect()
}

pub async fn read(
    host: String,
    batch: Batch,
) -> Result<HashMap<PullRequestUrl, PullRequest>, ForgeError> {
    let mut glab = Command::new("glab");
    glab.args(["api", "graphql", "--hostname", &host])
        .arg("-f")
        .arg(format!("query={}", query(batch.len())));
    // glab sends the token of these variables to whatever host it is given, over the one it holds
    // for that host: the token of gitlab.com would leak to every other instance.
    if host != "gitlab.com" {
        for variable in ["GITLAB_TOKEN", "GITLAB_ACCESS_TOKEN", "OAUTH_TOKEN"] {
            glab.env_remove(variable);
        }
    }
    for (at, (_, merge_request)) in batch.iter().enumerate() {
        glab.arg("-f")
            .arg(format!("f{at}={}", merge_request.project))
            .arg("-f")
            .arg(format!("i{at}={}", merge_request.number));
    }
    let output = run(glab).await?;
    let urls = batch.into_iter().map(|(url, _)| url).collect();
    parse(urls, &output.stdout).ok_or_else(|| ForgeError::unreadable(&output))
}

fn query(count: usize) -> String {
    let variables: Vec<_> = (0..count)
        .map(|at| format!("$f{at}: ID!, $i{at}: String!"))
        .collect();
    let fields: Vec<_> = (0..count)
        .map(|at| {
            format!(
                "p{at}: project(fullPath: $f{at}) {{ mergeRequest(iid: $i{at}) {{ ...mergeRequest }} }}"
            )
        })
        .collect();
    format!(
        "query({}) {{ {} }} \
         fragment mergeRequest on MergeRequest {{ title state draft conflicts detailedMergeStatus \
         headPipeline {{ status }} }}",
        variables.join(", "),
        fields.join(" ")
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    title: String,
    state: String,
    draft: bool,
    conflicts: bool,
    detailed_merge_status: Option<String>,
    head_pipeline: Option<Pipeline>,
}

#[derive(Deserialize)]
struct Pipeline {
    status: String,
}

impl From<Node> for PullRequest {
    fn from(node: Node) -> Self {
        let state = match node.state.as_str() {
            "opened" if node.draft => PullRequestState::Draft,
            "opened" => PullRequestState::Open,
            "merged" => PullRequestState::Merged,
            "closed" => PullRequestState::Closed,
            _ => PullRequestState::Unknown,
        };
        let pending = matches!(state, PullRequestState::Draft | PullRequestState::Open);
        let checks = node.head_pipeline.and_then(|it| match it.status.as_str() {
            "SUCCESS" => Some(Checks::Passing),
            "FAILED" | "CANCELED" => Some(Checks::Failing),
            "SKIPPED" => None,
            _ => Some(Checks::Pending),
        });
        // GitLab only says why a merge request cannot merge, never that it was approved.
        let review = match node.detailed_merge_status.as_deref() {
            Some("NOT_APPROVED") => Some(Review::Required),
            Some("REQUESTED_CHANGES") => Some(Review::ChangesRequested),
            _ => None,
        };
        Self {
            title: node.title,
            state,
            checks: checks.filter(|_| pending),
            review: review.filter(|_| pending),
            conflicts: Some(pending && node.conflicts),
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
                let node = data.get_mut(&format!("p{at}"))?["mergeRequest"].take();
                Some((url, serde_json::from_value::<Node>(node).ok()?.into()))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn url(host: &str, number: usize) -> PullRequestUrl {
        PullRequestUrl::parse(&format!("https://{host}/g/sub/p/-/merge_requests/{number}")).unwrap()
    }

    fn node(state: &str, merge_status: &str, pipeline: &str) -> Value {
        json!({"mergeRequest": {
            "title": "ship it",
            "state": state,
            "draft": false,
            "conflicts": true,
            "detailedMergeStatus": merge_status,
            "headPipeline": {"status": pipeline},
        }})
    }

    fn read_one(node: &Value) -> PullRequest {
        let url = url("gitlab.com", 1);
        let answer = json!({"data": {"p0": node}}).to_string();
        parse(vec![url.clone()], answer.as_bytes())
            .unwrap()
            .remove(&url)
            .unwrap()
    }

    #[test]
    fn an_open_merge_request_says_what_holds_it() {
        let merge_request = read_one(&node("opened", "REQUESTED_CHANGES", "FAILED"));

        assert_eq!(
            merge_request,
            PullRequest {
                title: "ship it".to_owned(),
                state: PullRequestState::Open,
                checks: Some(Checks::Failing),
                review: Some(Review::ChangesRequested),
                conflicts: Some(true),
            }
        );
    }

    #[test]
    fn nothing_holds_a_merged_merge_request() {
        let merged = read_one(&node("merged", "NOT_OPEN", "RUNNING"));

        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!((merged.checks, merged.conflicts), (None, Some(false)));
    }

    #[test]
    fn one_out_of_reach_does_not_hide_the_others() {
        let (first, second, third) = (url("a.com", 1), url("a.com", 2), url("a.com", 3));
        let answer = json!({"data": {
            "p0": null,
            "p1": {"mergeRequest": null},
            "p2": node("opened", "MERGEABLE", "SUCCESS"),
        }});

        let read = parse(
            vec![first, second, third.clone()],
            answer.to_string().as_bytes(),
        )
        .unwrap();

        assert_eq!(read.keys().collect::<Vec<_>>(), [&third]);
    }

    #[test]
    fn asks_each_host_for_its_own_a_batch_at_a_time() {
        let mut urls: Vec<_> = (1..=BATCH + 1).map(|number| url("a.com", number)).collect();
        urls.push(url("b.com", 1));

        let batches = batches(urls);

        let sizes: Vec<_> = batches
            .iter()
            .map(|(host, all)| (host.as_str(), all.len()))
            .collect();
        assert_eq!(sizes, [("a.com", BATCH), ("a.com", 1), ("b.com", 1)]);
    }
}
