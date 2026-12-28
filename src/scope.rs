//! Scopes keep apart the topics of unrelated work, such as two employers or work and home. The
//! directory of a session decides its scope, so nobody has to say it, nor can get it wrong.

use std::path::{Path, PathBuf};
use std::str::FromStr;

/// One directory of a scope, written `name=directory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeRule {
    name: String,
    directory: PathBuf,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidScope {
    #[error("a scope is written `name=directory`")]
    Shape,
    #[error("the directory of a scope is an absolute path, or starts with `~/`")]
    Relative,
}

impl FromStr for ScopeRule {
    type Err = InvalidScope;

    fn from_str(raw: &str) -> Result<Self, InvalidScope> {
        let (name, directory) = raw.split_once('=').ok_or(InvalidScope::Shape)?;
        let (name, directory) = (name.trim(), directory.trim());
        if name.is_empty() || directory.is_empty() || name.contains(char::is_control) {
            return Err(InvalidScope::Shape);
        }
        // A shell leaves the tilde alone in the middle of a word, as in `FIL_SCOPES=work=~/work`.
        let directory = match (directory.strip_prefix("~/"), std::env::home_dir()) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => PathBuf::from(directory),
        };
        if directory.is_relative() {
            return Err(InvalidScope::Relative);
        }
        Ok(Self {
            name: name.to_owned(),
            directory: resolved(&directory),
        })
    }
}

/// A process sees its directory without the symbolic links the user wrote. What is gone, such as a
/// removed git worktree, is resolved from what is left of its path.
fn resolved(directory: &Path) -> PathBuf {
    directory
        .ancestors()
        .find_map(|ancestor| {
            let rest = directory.strip_prefix(ancestor).ok()?;
            Some(ancestor.canonicalize().ok()?.join(rest))
        })
        .unwrap_or_else(|| directory.to_owned())
}

#[derive(Debug, Clone, Default)]
pub struct Scopes(Vec<ScopeRule>);

impl Scopes {
    pub fn new(rules: Vec<ScopeRule>) -> Self {
        Self(rules)
    }

    /// The scope of a directory: the one that holds it most closely, if any does.
    pub fn of(&self, directory: &str) -> Option<&str> {
        let directory = resolved(Path::new(directory));
        self.0
            .iter()
            .filter(|rule| directory.starts_with(&rule.directory))
            .max_by_key(|rule| rule.directory.components().count())
            .map(|rule| rule.name.as_str())
    }
}

#[cfg(test)]
pub mod testing {
    /// `/work` has no drive on Windows, so it is not absolute there.
    pub fn absolute(path: &str) -> String {
        let drive = if cfg!(windows) { "C:" } else { "" };
        format!("{drive}{path}")
    }

    /// The rule that puts a directory in a scope.
    pub fn rule(name: &str, directory: &str) -> String {
        format!("{name}={}", absolute(directory))
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{absolute, rule};
    use super::*;

    fn scopes(rules: &[&str]) -> Scopes {
        Scopes::new(rules.iter().map(|rule| rule.parse().unwrap()).collect())
    }

    #[test]
    fn a_directory_belongs_to_the_scope_that_holds_it_most_closely() {
        let scopes = scopes(&[
            &rule("work", "/src"),
            &rule("client", "/src/client"),
            &rule("work", "/notes"),
        ]);
        let cases = [
            ("/src", Some("work")),
            ("/src/api", Some("work")),
            ("/src/client/api", Some("client")),
            ("/src/clients", Some("work")),
            ("/notes/2026", Some("work")),
            ("/home", None),
        ];
        for (directory, expected) in cases {
            let scope = scopes.of(&absolute(directory));

            assert_eq!(scope, expected, "{directory}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn follows_the_symbolic_links_of_a_directory() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let scopes = scopes(&[&format!("work={}", link.display())]);

        for directory in [real.join("gone"), link.join("gone"), real] {
            let scope = scopes.of(&directory.display().to_string());

            assert_eq!(scope, Some("work"), "{directory:?}");
        }
    }

    #[test]
    fn expands_the_home_directory() {
        let rule: ScopeRule = "work=~/no/such/directory".parse().unwrap();

        let home = std::env::home_dir().unwrap();
        assert_eq!(rule.directory, resolved(&home.join("no/such/directory")));
    }

    #[test]
    fn refuses_what_does_not_name_a_directory() {
        let cases = [
            ("work", InvalidScope::Shape),
            ("=/src", InvalidScope::Shape),
            ("work=", InvalidScope::Shape),
            ("work=src", InvalidScope::Relative),
        ];
        for (raw, expected) in cases {
            let rule = raw.parse::<ScopeRule>();

            assert_eq!(rule, Err(expected), "{raw}");
        }
    }
}
