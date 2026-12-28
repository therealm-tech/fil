//! What stands in the input box of Claude Code, read from the screen: nothing else tells whether the
//! user is writing.

const RESET: &str = "\u{1b}[0m";
const DIM: &str = "\u{1b}[2m";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Empty,
    /// Text that Claude Code can stash, and gives back after the next message.
    Draft,
    /// Something that would not come back by itself, such as a shell command.
    Other,
}

/// `screen` is the visible part of the pane, with its styles.
pub fn read(screen: &str) -> Input {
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

            let read = read(&screen);

            assert_eq!(read, expected, "{input}");
        }
    }

    #[test]
    fn a_screen_without_an_input_box_is_not_an_empty_one() {
        let read = read("❯ a message already sent\n⏺ OK");

        assert_eq!(read, Input::Other);
    }
}
