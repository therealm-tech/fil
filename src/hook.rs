//! What Claude Code reports to its hooks: each command an agent ran, its sub-agents included, which
//! is how fil learns of the pull requests a session opens, and each session that starts.

use serde::Deserialize;

use crate::pull_request::{self, PullRequestUrl};

const OPENING: [&str; 2] = ["gh pr create", "glab mr create"];

#[derive(Debug, Deserialize)]
#[serde(tag = "hook_event_name")]
pub enum Event {
    PostToolUse(ToolUse),
    /// A command that failed may have opened a pull request first.
    PostToolUseFailure(ToolUse),
    /// Also when the user resumes a conversation or clears it, which changes the session.
    SessionStart {
        session_id: String,
    },
    #[serde(other)]
    Other,
}

/// The fields fil reads of the
/// [`PostToolUse` input](https://code.claude.com/docs/en/hooks#posttooluse-input), and of that of
/// `PostToolUseFailure`.
#[derive(Debug, Deserialize)]
pub struct ToolUse {
    /// The session of the user, even when a sub-agent ran the command.
    pub session_id: String,
    #[serde(default)]
    tool_input: serde_json::Value,
    #[serde(default)]
    tool_response: serde_json::Value,
    /// The output of a command that failed, after its exit code.
    #[serde(default)]
    error: String,
}

impl ToolUse {
    /// The pull requests the command opened.
    pub fn opened(&self) -> Vec<PullRequestUrl> {
        if !self.is_opening() {
            return Vec::new();
        }
        let stdout = self.tool_response["stdout"].as_str().unwrap_or_default();
        let mut opened = pull_request::alone_on_a_line(stdout);
        opened.extend(pull_request::alone_on_a_line(&self.error));
        tracing::debug!(session = %self.session_id, count = opened.len(), "opening command read");
        opened
    }

    /// The file an opening command goes on writing to, once in the background.
    pub fn background_output(&self) -> Option<&str> {
        let path = self.tool_response["backgroundOutputPath"].as_str()?;
        self.is_opening().then_some(path)
    }

    fn is_opening(&self) -> bool {
        let command = self.tool_input["command"].as_str().unwrap_or_default();
        OPENING.iter().any(|opening| command.contains(opening))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn opened(command: &str, stdout: &str) -> Vec<String> {
        let input = json!({
            "session_id": "s1",
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "tool_response": {"stdout": stdout, "stderr": "", "interrupted": false},
        });
        let tool_use: ToolUse = serde_json::from_value(input).unwrap();
        tool_use.opened().iter().map(ToString::to_string).collect()
    }

    #[test]
    fn finds_the_pull_request_a_command_opened_among_its_output() {
        let stdout =
            "8bd0528 G subject\nhttps://github.com/o/r/pull/4\nsee https://github.com/o/r/pull/1\n";

        let urls = opened("git push && gh pr create --title x", stdout);

        assert_eq!(urls, ["https://github.com/o/r/pull/4"]);
    }

    #[test]
    fn finds_the_pull_request_a_command_opened_before_it_failed() {
        let input = json!({
            "hook_event_name": "PostToolUseFailure",
            "session_id": "s1",
            "tool_input": {"command": "gh pr create --title x; gh pr checks"},
            "error": "Exit code 8\nhttps://github.com/o/r/pull/4\nlint\tpending",
        });

        let event = serde_json::from_value(input).unwrap();

        let Event::PostToolUseFailure(tool_use) = event else {
            panic!("{event:?}");
        };
        let urls: Vec<_> = tool_use.opened().iter().map(ToString::to_string).collect();
        assert_eq!(urls, ["https://github.com/o/r/pull/4"]);
    }

    #[test]
    fn follows_only_the_background_commands_that_open_a_pull_request() {
        let cases = [
            ("git push && gh pr create", Some("/tmp/b1.output")),
            ("cargo test", None),
        ];
        for (command, expected) in cases {
            let tool_use: ToolUse = serde_json::from_value(json!({
                "session_id": "s1",
                "tool_input": {"command": command},
                "tool_response": {"stdout": "", "backgroundOutputPath": "/tmp/b1.output"},
            }))
            .unwrap();

            let path = tool_use.background_output();

            assert_eq!(path, expected, "{command}");
        }
    }

    #[test]
    fn tells_which_session_starts() {
        let input =
            json!({"hook_event_name": "SessionStart", "session_id": "s2", "source": "clear"});

        let event = serde_json::from_value(input).unwrap();

        assert!(matches!(event, Event::SessionStart { session_id } if session_id == "s2"));
    }

    #[test]
    fn reads_a_command_among_the_other_events() {
        let input = json!({"hook_event_name": "PostToolUse", "session_id": "s1"});

        let event = serde_json::from_value(input).unwrap();

        assert!(matches!(event, Event::PostToolUse(tool_use) if tool_use.session_id == "s1"));
    }

    #[test]
    fn leaves_alone_an_event_it_does_not_know() {
        let input = json!({"hook_event_name": "Stop", "session_id": "s1"});

        let event = serde_json::from_value(input).unwrap();

        assert!(matches!(event, Event::Other));
    }

    #[test]
    fn ignores_a_command_that_only_reads_pull_requests() {
        let urls = opened("gh pr view 4 --json url", "https://github.com/o/r/pull/4\n");

        assert_eq!(urls.len(), 0, "{urls:?}");
    }

    #[test]
    fn ignores_a_tool_without_a_command() {
        let input = json!({"session_id": "s1", "tool_response": "text"});
        let tool_use: ToolUse = serde_json::from_value(input).unwrap();

        let urls = tool_use.opened();

        assert_eq!(urls.len(), 0, "{urls:?}");
    }
}
