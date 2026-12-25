//! Pull requests, GitLab's merge requests included, as a URL names them.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PullRequestUrl(String);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not the URL of a pull request")]
pub struct InvalidUrl(String);

impl PullRequestUrl {
    /// Keeps what names the pull request, and drops the page of it the URL points at.
    pub fn parse(raw: &str) -> Result<Self, InvalidUrl> {
        let raw = raw.trim();
        let invalid = || InvalidUrl(raw.to_owned());
        let path = raw.strip_prefix("https://").ok_or_else(invalid)?;
        let path = path.split(['?', '#']).next().unwrap_or(path);
        let parts: Vec<_> = path.split('/').collect();
        let number = match parts.as_slice() {
            [_, _, _, "pull", ..] => 4,
            _ => {
                2 + parts
                    .windows(2)
                    .position(|pair| pair == ["-", "merge_requests"])
                    .filter(|at| *at >= 3)
                    .ok_or_else(invalid)?
            }
        };
        let named = parts.get(..=number).ok_or_else(invalid)?;
        let numbered = named[number].parse::<u64>().is_ok();
        let clean = |part: &&str| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
        };
        if numbered && named.iter().all(clean) {
            Ok(Self(format!("https://{}", named.join("/"))))
        } else {
            Err(invalid())
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_on_github(&self) -> bool {
        self.0.starts_with("https://github.com/")
    }
}

impl fmt::Display for PullRequestUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_what_names_the_pull_request() {
        let cases = [
            (
                "https://github.com/o/r/pull/4",
                "https://github.com/o/r/pull/4",
            ),
            (
                " https://github.com/o/r/pull/4/files#diff-1\n",
                "https://github.com/o/r/pull/4",
            ),
            (
                "https://github.com/o/r/pull/4?w=1",
                "https://github.com/o/r/pull/4",
            ),
            (
                "https://git.example.com/g/sub/p/-/merge_requests/12/diffs",
                "https://git.example.com/g/sub/p/-/merge_requests/12",
            ),
        ];
        for (raw, expected) in cases {
            let url = PullRequestUrl::parse(raw);

            assert_eq!(
                url.as_ref().map(PullRequestUrl::as_str),
                Ok(expected),
                "{raw}"
            );
        }
    }

    #[test]
    fn refuses_what_is_not_a_pull_request() {
        for raw in [
            "",
            "#4",
            "https://github.com/o/r",
            "https://github.com/o/r/pull",
            "https://github.com/o/r/pull/new/branch",
            "https://github.com/o/r/issues/4",
            "https://github.com/o//pull/4",
            "https://git.example.com/-/merge_requests/1",
            "see https://github.com/o/r/pull/4",
        ] {
            let url = PullRequestUrl::parse(raw);

            assert_eq!(url, Err(InvalidUrl(raw.trim().to_owned())));
        }
    }
}
