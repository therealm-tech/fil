//! What stands in the input box of an agent, read from the screen: nothing else tells whether the
//! user is writing.

use std::time::Duration;

use crate::backend::AgentKind;

/// Claude Code sets the draft aside, and gives it back after the next message.
pub const STASH: &str = "ctrl+s";
pub const STASH_POLL: Duration = Duration::from_millis(100);
pub const STASH_POLLS: usize = 20;

const RESET: &str = "\u{1b}[0m";
const DIM: &str = "\u{1b}[2m";
const INVERSE: &str = "\u{1b}[7m";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Empty,
    /// Text that Claude Code can stash, and gives back after the next message.
    Draft,
    /// Something that would not come back by itself, such as a shell command, or any draft in Pi.
    Other,
}

/// `screen` is the visible part of the pane, with its styles.
pub fn read(agent: AgentKind, screen: &str) -> Input {
    match agent {
        AgentKind::ClaudeCode => read_claude_code(screen),
        AgentKind::Pi => read_pi(screen),
    }
}

/// Pi has no sign before what is written. Its box is between the last two rules, and shows a cursor
/// of its own, which a dialog in place of the box does not.
fn read_pi(screen: &str) -> Input {
    let lines: Vec<_> = screen.lines().collect();
    // The upper rule holds words while the agent works, or when the draft is longer than the box.
    let mut rules = (0..lines.len())
        .rev()
        .filter(|at| plain(lines[*at]).starts_with("──"));
    let (Some(bottom), Some(top)) = (rules.next(), rules.next()) else {
        return Input::Other;
    };
    let written = &lines[top + 1..bottom];
    let blank = written.iter().all(|line| plain(line).trim().is_empty());
    if blank && written.iter().any(|line| line.contains(INVERSE)) {
        Input::Empty
    } else {
        Input::Other
    }
}

fn read_claude_code(screen: &str) -> Input {
    let lines: Vec<_> = screen.lines().map(str::trim_end).collect();
    let is_rule = |line: &str| line.contains("────");
    // The box is between two rules. Messages already sent start with the same sign, without a rule.
    let Some(first) = (1..lines.len())
        .rev()
        .find(|at| is_rule(lines[at - 1]) && plain(lines[*at]).starts_with('❯'))
    else {
        return Input::Other;
    };
    let below = lines[first + 1..].iter().take_while(|line| !is_rule(line));
    let written = lines[first]
        .split_once('❯')
        .map_or("", |(_, written)| written);
    let suggested = written
        .trim_start()
        .trim_start_matches(RESET)
        .starts_with(DIM);
    let blank = |line: &str| plain(line).trim().is_empty();
    if suggested || (blank(written) && below.into_iter().all(|line| blank(line))) {
        Input::Empty
    } else {
        Input::Draft
    }
}

fn plain(line: &str) -> String {
    let mut parts = line.split("\u{1b}[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let text = part.find(|c: char| c.is_ascii_alphabetic());
        plain.push_str(text.map_or("", |at| &part[at + 1..]));
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: &str = "\u{1b}[0m\u{1b}[38;2;136;136;136m──────────";

    #[test]
    fn tells_a_draft_from_what_the_agent_displays() {
        let cases = [
            ("❯", Input::Empty),
            (
                "❯\u{a0}\u{1b}[0m\u{1b}[2mwrite the haiku\u{1b}[0m",
                Input::Empty,
            ),
            ("❯\u{a0}my unfinished draft", Input::Draft),
            (
                "❯\u{a0}\u{1b}[0m\u{1b}[38;2;177;185;249m/compact \u{1b}[0mnow",
                Input::Draft,
            ),
            ("❯\n  second line", Input::Draft),
            (
                "\u{1b}[0m\u{1b}[38;2;253;93;177m!\u{a0}\u{1b}[0mls -l",
                Input::Other,
            ),
        ];
        for (input, expected) in cases {
            let screen =
                format!("❯ a message already sent\n⏺ OK\n{RULE}\n{input}\n{RULE}\n  status");

            let read = read(AgentKind::ClaudeCode, &screen);

            assert_eq!(read, expected, "{input}");
        }
    }

    #[test]
    fn a_screen_without_an_input_box_is_not_an_empty_one() {
        let read = read(AgentKind::ClaudeCode, "❯ a message already sent\n⏺ OK");

        assert_eq!(read, Input::Other);
    }

    const PI_RULE: &str = "\u{1b}[0m\u{1b}[2m──────────\u{1b}[0m";
    const PI_CURSOR: &str = "\u{1b}[0m\u{1b}[7m \u{1b}[0m";

    #[test]
    fn an_empty_box_of_pi_is_free_even_while_it_works() {
        let working = "\u{1b}[0m\u{1b}[2m── ⠼\u{1b}[0m \u{1b}[0m\u{1b}[2mWorking ────\u{1b}[0m";
        for top in [PI_RULE, working] {
            let screen = format!(" OK\n{top}\n{PI_CURSOR}\n{PI_RULE}\n/work\n1.2%/128k");

            let read = read(AgentKind::Pi, &screen);

            assert_eq!(read, Input::Empty, "{top}");
        }
    }

    #[test]
    fn what_stands_in_the_box_of_pi_cannot_be_set_aside() {
        let cases = [
            format!("my draft{PI_CURSOR}"),
            format!("my draft\n{PI_CURSOR}"),
            "\u{1b}[0m\u{1b}[7mm\u{1b}[0my draft".to_owned(),
            format!("!ls{PI_CURSOR}"),
            " Trust project folder?\n → Trust\n   Do not trust".to_owned(),
            String::new(),
        ];
        for input in cases {
            let screen = format!(" OK\n{PI_RULE}\n{input}\n{PI_RULE}\n/work\n1.2%/128k");

            let read = read(AgentKind::Pi, &screen);

            assert_eq!(read, Input::Other, "{input}");
        }
    }

    #[test]
    fn a_screen_without_the_box_of_pi_is_not_an_empty_one() {
        let read = read(AgentKind::Pi, &format!(" OK\n{PI_RULE}\n{PI_CURSOR}"));

        assert_eq!(read, Input::Other);
    }
}
