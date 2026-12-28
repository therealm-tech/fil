//! What the title an agent gives its terminal says of its work.

use crate::backend::AgentKind;

/// What the agent says it works on. `directory` is the one it runs in.
pub fn task<'a>(agent: Option<AgentKind>, title: &'a str, directory: &str) -> Option<&'a str> {
    if agent != Some(AgentKind::Pi) {
        return says_something(title).then_some(title);
    }
    // `π - <directory>`, or `π - <name> - <directory>` once the session has a name.
    let (_, directory) = directory.rsplit_once(['/', '\\'])?;
    title
        .strip_prefix("π - ")?
        .strip_suffix(directory)?
        .strip_suffix(" - ")
}

/// A tab nobody named has a number, and Claude Code goes by its own name until its first task.
pub fn says_something(title: &str) -> bool {
    !title.chars().all(|c| c.is_ascii_digit()) && title != "Claude Code"
}
