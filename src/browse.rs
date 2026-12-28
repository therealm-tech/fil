//! Opens a pull request of the session on screen in the browser. It runs in a window of its own that
//! closes with it, so whatever it has to say waits for a key.

use std::io::{self, Write, stdout};
use std::path::Path;

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{Color, Print, ResetColor, SetForegroundColor};
use crossterm::terminal::{
    self, Clear, ClearType, DisableLineWrap, EnableLineWrap, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use crossterm::{execute, queue};

use crate::backend::{BackendError, Health};
use crate::forge::{Forge, Forges};
use crate::glance;
use crate::pull_request::PullRequestUrl;
use crate::store::{Store, StoreError};

#[derive(Debug, thiserror::Error)]
enum BrowseError {
    #[error("No agent session here")]
    NoSession,
    #[error("Set FIL_BACKEND to what displays the sessions")]
    NoBackend,
    #[error("Session not found: what displays it does not answer")]
    Backend,
    #[error("Pull requests not read: {0}")]
    Store(#[from] StoreError),
    #[error("No open pull request")]
    NothingOpen,
    #[error("Browser not opened: {0}")]
    Browser(io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    url: PullRequestUrl,
    name: String,
    title: String,
    health: Health,
}

pub async fn run(database: &Path, session: Result<Option<String>, BackendError>) -> io::Result<()> {
    eprintln!("Reading pull requests…");
    let opened = match find(database, &Forges, session).await {
        Ok(choices) => match choose(choices)? {
            Some(url) => {
                tracing::debug!(%url, "opening the browser");
                open::that_detached(url.as_str()).map_err(BrowseError::Browser)
            }
            None => Ok(()),
        },
        Err(error) => Err(error),
    };
    match opened {
        Ok(()) => Ok(()),
        Err(error) => {
            tracing::debug!(?error, "nothing opened");
            Screen::enter()?.say(&error.to_string())
        }
    }
}

async fn find(
    database: &Path,
    forge: &impl Forge,
    session: Result<Option<String>, BackendError>,
) -> Result<Vec<Choice>, BrowseError> {
    let session = match session {
        Ok(session) => session.ok_or(BrowseError::NoSession)?,
        Err(BackendError::Unsupported) => return Err(BrowseError::NoBackend),
        Err(BackendError::Unavailable | BackendError::Failed) => return Err(BrowseError::Backend),
    };
    let store = Store::open(database).await?;
    let choices = open_ones(&store, forge, &session).await?;
    tracing::debug!(%session, open = choices.len(), "pull requests read");
    if choices.is_empty() {
        return Err(BrowseError::NothingOpen);
    }
    Ok(choices)
}

async fn open_ones(
    store: &Store,
    forge: &impl Forge,
    session: &str,
) -> Result<Vec<Choice>, StoreError> {
    let urls = glance::urls(&store.pull_requests_of_session(session).await?);
    if urls.is_empty() {
        return Ok(Vec::new());
    }
    let read = forge.pull_requests(urls.clone()).await;
    Ok(glance::open(&urls, &read)
        .into_iter()
        .map(|(health, url)| {
            let (project, number) = url.project_and_number();
            Choice {
                url: url.clone(),
                name: format!("{project}#{number}"),
                title: read.get(url).map_or_else(String::new, |read| {
                    // Anyone can write a title, and the terminal would obey its escape sequences.
                    read.title.chars().filter(|c| !c.is_control()).collect()
                }),
                health,
            }
        })
        .collect())
}

fn choose(mut choices: Vec<Choice>) -> io::Result<Option<PullRequestUrl>> {
    if choices.len() == 1 {
        return Ok(choices.pop().map(|choice| choice.url));
    }
    let mut list = List {
        choices,
        selected: 0,
    };
    let mut screen = Screen::enter()?;
    loop {
        screen.draw(&list)?;
        let Event::Key(key) = event::read()? else {
            continue;
        };
        match list.press(key) {
            Step::Stay => {}
            Step::Open(url) => return Ok(Some(url)),
            Step::Close => return Ok(None),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Stay,
    Open(PullRequestUrl),
    Close,
}

struct List {
    choices: Vec<Choice>,
    selected: usize,
}

impl List {
    fn press(&mut self, key: KeyEvent) -> Step {
        // Windows also tells when a key is released.
        if key.kind == KeyEventKind::Release {
            return Step::Stay;
        }
        let last = self.choices.len().saturating_sub(1);
        match key.code {
            KeyCode::Up => self.selected = self.selected.checked_sub(1).unwrap_or(last),
            KeyCode::Down if self.selected == last => self.selected = 0,
            KeyCode::Down => self.selected += 1,
            KeyCode::Enter => return self.open(self.selected),
            KeyCode::Char(digit @ '1'..='9') => {
                return self.open(digit as usize - '1' as usize);
            }
            KeyCode::Esc | KeyCode::Char('q') => return Step::Close,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Step::Close;
            }
            _ => {}
        }
        Step::Stay
    }

    fn open(&self, at: usize) -> Step {
        self.choices
            .get(at)
            .map_or(Step::Stay, |choice| Step::Open(choice.url.clone()))
    }

    /// The first choice to show, so that the selected one is among the `room` that fit.
    fn first(&self, room: usize) -> usize {
        (self.selected + 1).saturating_sub(room)
    }

    /// What comes before the pull request, its name, and its title.
    fn line(&self, at: usize, width: usize) -> (String, String, String) {
        let choice = &self.choices[at];
        let longest = self.choices.iter().map(|c| c.name.chars().count()).max();
        let marker = if at == self.selected { '>' } else { ' ' };
        let digit = if at < 9 {
            (at + 1).to_string()
        } else {
            " ".to_owned()
        };
        let start = format!("{marker} {digit}  ");
        let name = format!("• {:<1$}", choice.name, longest.unwrap_or(0));
        let used = start.chars().count() + name.chars().count() + 2;
        let title = cut(&choice.title, width.saturating_sub(used));
        (start, name, format!("  {title}"))
    }
}

fn cut(text: &str, room: usize) -> String {
    if text.chars().count() <= room {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(room.saturating_sub(1)).collect();
    if room > 0 {
        cut.push('…');
    }
    cut
}

fn color(health: Health) -> Color {
    match health {
        Health::Failing => Color::Red,
        Health::Waiting => Color::Yellow,
        Health::Passing => Color::Green,
        Health::Draft => Color::DarkGrey,
        Health::Unknown => Color::Reset,
    }
}

/// The whole terminal, given back when dropped.
struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let screen = Self;
        execute!(stdout(), EnterAlternateScreen, DisableLineWrap, Hide)?;
        Ok(screen)
    }

    // Nothing but a screen can be drawn on.
    #[allow(clippy::unused_self)]
    fn draw(&mut self, list: &List) -> io::Result<()> {
        let (width, height) = terminal::size()?;
        let mut out = stdout().lock();
        let room = usize::from(height).saturating_sub(2).max(1);
        let first = list.first(room);
        let end = list.choices.len().min(first + room);
        queue!(out, Clear(ClearType::All), MoveTo(0, 0))?;
        for at in first..end {
            let (start, name, title) = list.line(at, width.into());
            queue!(
                out,
                Print(start),
                SetForegroundColor(color(list.choices[at].health)),
                Print(name),
                ResetColor,
                Print(title),
                Print("\r\n"),
            )?;
        }
        queue!(out, Print("\r\n"), Print("↑↓ enter  1-9 open  esc close"))?;
        out.flush()
    }

    // As above.
    #[allow(clippy::unused_self)]
    fn say(&mut self, message: &str) -> io::Result<()> {
        // A message may take several lines.
        execute!(
            stdout(),
            EnableLineWrap,
            Clear(ClearType::All),
            MoveTo(0, 0),
            Print(message)
        )?;
        loop {
            if let Event::Key(key) = event::read()?
                && key.kind != KeyEventKind::Release
            {
                return Ok(());
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(stdout(), Show, EnableLineWrap, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::forge::{Checks, MockForge, PullRequest, PullRequestState};

    fn url(number: usize) -> PullRequestUrl {
        PullRequestUrl::parse(&format!("https://github.com/o/api/pull/{number}")).unwrap()
    }

    fn pull_request(title: &str, state: PullRequestState, checks: Checks) -> PullRequest {
        PullRequest {
            title: title.to_owned(),
            state,
            checks: Some(checks),
            review: None,
            conflicts: Some(false),
        }
    }

    fn forge(read: Vec<(usize, PullRequest)>) -> MockForge {
        let read: HashMap<_, _> = read.into_iter().map(|(n, read)| (url(n), read)).collect();
        let mut forge = MockForge::new();
        forge.expect_pull_requests().returning(move |_| {
            let read = read.clone();
            Box::pin(async { read })
        });
        forge
    }

    /// A database where the session `s` opened pull requests 1 to `count`.
    async fn database(count: usize) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fil.db");
        let store = Store::open(&path).await.unwrap();
        for number in 1..=count {
            store.record(&url(number), "s").await.unwrap();
        }
        (directory, path)
    }

    fn session() -> String {
        "s".to_owned()
    }

    fn list(count: usize) -> List {
        let choices = (1..=count)
            .map(|number| Choice {
                url: url(number),
                name: format!("api#{number}"),
                title: format!("title {number}"),
                health: Health::Passing,
            })
            .collect();
        List {
            choices,
            selected: 0,
        }
    }

    fn press(list: &mut List, code: KeyCode) -> Step {
        list.press(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[tokio::test]
    async fn offers_what_may_be_open_and_what_presses_the_most_first() {
        let (_directory, path) = database(5).await;
        let forge = forge(vec![
            (
                1,
                pull_request("a", PullRequestState::Open, Checks::Passing),
            ),
            (
                2,
                pull_request("b", PullRequestState::Merged, Checks::Passing),
            ),
            (
                3,
                pull_request("c", PullRequestState::Draft, Checks::Failing),
            ),
            (
                4,
                pull_request("d", PullRequestState::Closed, Checks::Passing),
            ),
        ]);

        let choices = find(&path, &forge, Ok(Some(session()))).await.unwrap();

        let offered: Vec<_> = choices
            .iter()
            .map(|choice| (choice.name.as_str(), choice.title.as_str()))
            .collect();
        assert_eq!(offered, [("api#5", ""), ("api#1", "a"), ("api#3", "c")]);
    }

    #[tokio::test]
    async fn a_title_cannot_drive_the_terminal() {
        let (_directory, path) = database(1).await;
        let title = "a\u{1b}[2Jb\u{7}\u{9b}";
        let forge = forge(vec![(
            1,
            pull_request(title, PullRequestState::Open, Checks::Passing),
        )]);

        let choices = find(&path, &forge, Ok(Some(session()))).await.unwrap();

        assert_eq!(choices[0].title, "a[2Jb");
    }

    #[tokio::test]
    async fn says_why_there_is_nothing_to_open() {
        let cases = [
            (Ok(Some(session())), "No open pull request"),
            (Ok(None), "No agent session here"),
            (
                Err(BackendError::Unsupported),
                "Set FIL_BACKEND to what displays the sessions",
            ),
            (
                Err(BackendError::Unavailable),
                "Session not found: what displays it does not answer",
            ),
        ];
        for (session, expected) in cases {
            let (_directory, path) = database(0).await;

            let found = find(&path, &MockForge::new(), session.clone()).await;

            assert_eq!(found.unwrap_err().to_string(), expected, "{session:?}");
        }
    }

    #[test]
    fn a_single_pull_request_is_not_asked_about() {
        let choices = list(1).choices;

        let chosen = choose(choices).unwrap();

        assert_eq!(chosen, Some(url(1)));
    }

    #[test]
    fn enter_opens_the_selected_one() {
        let cases: [(&[KeyCode], usize); 4] = [
            (&[], 1),
            (&[KeyCode::Down], 2),
            (&[KeyCode::Up], 3),
            (&[KeyCode::Down, KeyCode::Down, KeyCode::Down], 1),
        ];
        for (moves, expected) in cases {
            let mut list = list(3);
            for code in moves {
                press(&mut list, *code);
            }

            let step = press(&mut list, KeyCode::Enter);

            assert_eq!(step, Step::Open(url(expected)), "{moves:?}");
        }
    }

    #[test]
    fn a_digit_opens_the_one_it_numbers() {
        let cases = [('2', Step::Open(url(2))), ('4', Step::Stay)];
        for (digit, expected) in cases {
            let step = press(&mut list(3), KeyCode::Char(digit));

            assert_eq!(step, expected, "{digit}");
        }
    }

    #[test]
    fn the_usual_keys_close_the_list() {
        let cases = [
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ];
        for key in cases {
            let step = list(3).press(key);

            assert_eq!(step, Step::Close, "{key:?}");
        }
    }

    #[test]
    fn a_released_key_does_nothing() {
        let key =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release);

        let step = list(3).press(key);

        assert_eq!(step, Step::Stay);
    }

    #[test]
    fn lines_up_the_titles_and_cuts_those_too_long() {
        let mut list = list(10);
        list.choices[0].title = "a title without an end".to_owned();

        let lines: Vec<_> = [0, 9]
            .map(|at| {
                let (start, name, title) = list.line(at, 24);
                format!("{start}{name}{title}")
            })
            .to_vec();

        assert_eq!(
            lines,
            ["> 1  • api#1   a title …", "     • api#10  title 10"]
        );
    }

    #[test]
    fn scrolls_to_the_selected_one() {
        let mut list = list(10);
        list.selected = 6;

        let first = list.first(5);

        assert_eq!(first, 2);
    }
}
