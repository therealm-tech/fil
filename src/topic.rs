use std::fmt;

const MAX_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicName(String);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidName {
    #[error("a topic needs a name")]
    Empty,
    #[error("a topic name is one line of at most {MAX_CHARS} characters: put the rest in its goal")]
    TooLong,
}

impl TopicName {
    pub fn parse(raw: &str) -> Result<Self, InvalidName> {
        let name = raw.trim();
        if name.is_empty() {
            return Err(InvalidName::Empty);
        }
        if name.chars().count() > MAX_CHARS || name.contains(char::is_control) {
            return Err(InvalidName::TooLong);
        }
        Ok(Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TopicName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_the_name() {
        let name = TopicName::parse("  SBOM rollout ").unwrap();

        assert_eq!(name.as_str(), "SBOM rollout");
    }

    #[test]
    fn refuses_a_blank_name() {
        let result = TopicName::parse("  ");

        assert_eq!(result, Err(InvalidName::Empty));
    }

    #[test]
    fn refuses_a_name_that_is_not_a_short_line() {
        for raw in ["a\nb".to_owned(), "é".repeat(MAX_CHARS + 1)] {
            let result = TopicName::parse(&raw);

            assert_eq!(result, Err(InvalidName::TooLong), "{raw:?}");
        }
    }
}
