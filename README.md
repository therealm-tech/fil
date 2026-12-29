# fil

[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/therealm-tech/fil/badge)](https://scorecard.dev/viewer/?uri=github.com/therealm-tech/fil) [![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18919/badge)](https://www.bestpractices.dev/projects/18919)

Groups coding-agent sessions by topic, driven by the agents themselves over MCP.

## Description

A topic is any name given to a piece of work: a whole project, or an effort that spans several
repositories. fil remembers which agent sessions belong to it, where each one started and what it
works on.

The user talks to their agent ("this one is for the SBOM rollout", "what is in that topic?") and
the agent calls fil. Parking a topic keeps a note of where the work stands and closes its sessions;
resuming it reopens them with their conversations. Finishing a topic closes its sessions too, and takes
it out of the list without deleting anything.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the design and the reasoning behind it.

## The need

Working with agents means having many sessions open at once. Terminals and agents group them by
directory, but work does not follow directories: rolling out one CI change over ten repositories
is ten sessions in ten places, while one repository holds sessions that have nothing in common.

Without a tool, what ties them together lives in the user's head, or in tab names kept up by hand.
With fil, "park this topic" clears the screen, and "back to the SBOM rollout" brings everything
back days later, from any session.

## Getting started

### Prerequisites

- macOS, Linux or Windows.
- An agent: [Claude Code](#claude-code), [Pi](#pi) or [OpenCode](#opencode).
- [GitHub CLI](https://cli.github.com) and [GitLab CLI](https://gitlab.com/gitlab-org/cli), for the
  forges you use, signed in, to read the state of pull requests and merge requests. For a GitLab
  other than gitlab.com, sign in with `glab auth login --hostname <host>`: fil ignores
  `GITLAB_TOKEN` there.
- Optionally, [herdr](#herdr) or [herdr-core](#herdr-core), which Ovis and the Herdr app run on, for
  fil to open and close sessions. Without either, fil only keeps track of them.

### Installation

With [Homebrew](https://brew.sh), on macOS and Linux:

```sh
brew install therealm-tech/tap/fil
```

Or download the archive of your platform from the
[latest release](https://github.com/therealm-tech/fil/releases/latest), and put the `fil` it holds
in a directory of your `PATH`:

| Platform | Archive |
| --- | --- |
| Linux, x64 | `fil-x86_64-unknown-linux-musl.tar.gz` |
| Linux, arm64 | `fil-aarch64-unknown-linux-musl.tar.gz` |
| macOS, Intel | `fil-x86_64-apple-darwin.tar.gz` |
| macOS, Apple silicon | `fil-aarch64-apple-darwin.tar.gz` |
| Windows, x64 | `fil-x86_64-pc-windows-msvc.tar.gz` |

Check that this repository built the archive you downloaded:

```sh
gh attestation verify fil-aarch64-apple-darwin.tar.gz --repo therealm-tech/fil
```

The attestation also ships with the release, as `fil-<version>.sigstore.json`, to pass with
`--bundle`. The dependencies of fil are listed in `fil-<version>.cdx.json`, a CycloneDX SBOM.

Or let Cargo build it from [crates.io](https://crates.io/crates/fil), with the latest stable
[Rust](https://rustup.rs):

```sh
cargo install --locked fil
```

Or build it from the repository, with [mise](https://mise.jdx.dev/installing-mise.html), which
installs the Rust toolchain:

```sh
git clone https://github.com/therealm-tech/fil.git
```

```sh
cd fil
```

```sh
mise trust
```

```sh
mise install
```

```sh
mise exec -- task install
```

Both builds land in `~/.cargo/bin`.

### Connecting an agent

The commands of this README run the build, `~/.cargo/bin/fil`: replace it with the path you
installed fil at.

With herdr or herdr-core, take the `mcp add` command of your agent from
[Setting up herdr](#setting-up-herdr) or [Setting up herdr-core](#setting-up-herdr-core) instead. The
rest is the same.

#### Claude Code

Declare fil to [Claude Code](https://docs.claude.com/en/docs/claude-code), for every project:

```sh
claude mcp add --scope user fil -- ~/.cargo/bin/fil mcp
```

And let it know of the pull requests your sessions open, in the `hooks` of
`~/.claude/settings.json`:

```json
{
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Bash",
        "hooks": [{ "type": "command", "command": "~/.cargo/bin/fil hook" }]
      }
    ],
    "PostToolUseFailure": [
      {
        "matcher": "Bash",
        "hooks": [{ "type": "command", "command": "~/.cargo/bin/fil hook" }]
      }
    ]
  }
}
```

`PostToolUseFailure` is for the commands that open a pull request, then fail.

Claude Code tells fil which session is calling, in `CLAUDE_CODE_SESSION_ID`: leave it unset.

#### Pi

[Pi](https://pi.dev) sessions join topics through the
[fil-pi](https://github.com/therealm-tech/fil-pi) extension, which declares fil to Pi: follow its
README instead of `pi mcp add`.

#### OpenCode

Declare fil to [OpenCode](https://opencode.ai):

```sh
opencode mcp add fil -- ~/.cargo/bin/fil mcp
```

It reads and manages topics, but does not tell fil which session is calling. So its own sessions
cannot join a topic, and `pr_attach` needs the name of one.

### Configuration

Give fil its variables in the command that declares it to the agent, with one `--env` each, or as
the README of fil-pi says for Pi. Each one has a flag of the same purpose, listed by `fil --help`,
`fil mcp --help` or `fil browse --help`.

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `FIL_DATABASE` | no | `$XDG_DATA_HOME/fil/fil.db`, or `~/.local/share/fil/fil.db` | SQLite database |
| `FIL_BACKEND` | no | `none` | What displays the sessions: `herdr`, see [herdr](#herdr), `herdr-core`, see [herdr-core](#herdr-core), or `none` |
| `FIL_SCOPES` | no | — | Directories whose topics are kept apart, see [Scopes](#scopes) |
| `FIL_LOG_FILTER` | no | `info` | `tracing` filter directive |
| `FIL_LOG_FORMAT` | no | `text` | `text` or `json`, written to stderr |

#### Scopes

Topics of unrelated work, such as two clients, or work and home, are kept apart by the directory a
session starts in. Name the directories in `FIL_SCOPES`, as `name=directory`, separated by commas,
beside the other variables you set:

```sh
claude mcp add --scope user fil --env FIL_SCOPES=work=~/work,home=~/personal -- ~/.cargo/bin/fil mcp
```

A session only sees the topics and sessions of its scope, and cannot join a topic of another. Two
scopes can each have a topic of the same name. A name can be given several directories, and the
closest one wins when they are nested. The directories left out share a scope without a name, and so
does everything when `FIL_SCOPES` is not set.

The first session of a scope brings in the topics that already existed, when all their sessions
belong there.

### Usage

Ask the agent, in a new session. Listing, opening, closing and messaging sessions
takes [herdr](#herdr) or [herdr-core](#herdr-core).

- "Create a topic for the SBOM rollout, and put this session in it."
- "Group my open sessions on the SBOM rollout in that topic."
- "Take this session out of its topic."
- "That pull request has nothing to do with this topic, remove it."
- "Which topics do I have?"
- "Open a session in `~/src/api` to discuss its SBOM."
- "Where are the pull requests of this topic?"
- "Tell the other sessions of this topic that the API changed."
- "Ask the API session which format it returns."
- "Close the API session, it is done."
- "Open a session in each of these repositories to add the SBOM, and close them as they finish."
- "Which sessions of this topic are done?"
- "Note where we are in this topic, I may have to reboot."
- "Rename this topic to supply chain."
- "Park this topic."
- "Back to the SBOM rollout: where was I?"
- "The SBOM rollout is finished."
- "Which topics did I finish?"

## herdr

With [herdr](https://herdr.dev), fil lists the open sessions, opens, closes and reopens them, sends
them messages, and shows their pull requests.

### Setting up herdr

Install the herdr integration of each agent you use.

For Claude Code:

```sh
herdr integration install claude
```

For Pi:

```sh
herdr integration install pi
```

Then declare fil with `FIL_BACKEND=herdr`. To Claude Code:

```sh
claude mcp add --scope user fil --env FIL_BACKEND=herdr -- ~/.cargo/bin/fil mcp
```

To OpenCode:

```sh
opencode mcp add fil --env FIL_BACKEND=herdr -- ~/.cargo/bin/fil mcp
```

For Pi, see the README of [fil-pi](https://github.com/therealm-tech/fil-pi).

herdr sets `HERDR_PANE_ID` and `HERDR_ACTIVE_PANE_ID`, which tell fil the pane an agent runs in and
the one you look at: leave them unset.

### Pi sessions in herdr

They are listed, parked, reopened with their conversation, and get messages, like those of Claude
Code, and a session started from Pi runs Pi. Only messages differ: they wait until the input box is
empty, since Pi cannot set a draft aside.

### Pull requests in the side bar

fil gives herdr the pull requests of each session and a summary for each topic. Add them to the rows
of `~/.config/herdr/config.toml`, in the colours of your choice:

```toml
[ui.sidebar.spaces]
rows = [
  ["state_icon", "workspace"],
  ["branch", "git_status"],
  [
    "$prs",
    { token = "$prs_failing", fg = "#f38ba8" },
    { token = "$prs_waiting", fg = "#fab387" },
  ],
]

[ui.sidebar.agents]
rows = [
  ["state_icon", "machine", "workspace", "tab"],
  [
    { token = "$pr1_failing", fg = "#f38ba8" },
    { token = "$pr1_waiting", fg = "#fab387" },
    { token = "$pr1_passing", fg = "#a6e3a1" },
    { token = "$pr1_draft", fg = "#7f849c" },
    "$pr1",
  ],
  [
    { token = "$pr2_failing", fg = "#f38ba8" },
    { token = "$pr2_waiting", fg = "#fab387" },
    { token = "$pr2_passing", fg = "#a6e3a1" },
    { token = "$pr2_draft", fg = "#7f849c" },
    "$pr2",
  ],
  [
    { token = "$pr3_failing", fg = "#f38ba8" },
    { token = "$pr3_waiting", fg = "#fab387" },
    { token = "$pr3_passing", fg = "#a6e3a1" },
    { token = "$pr3_draft", fg = "#7f849c" },
    "$pr3",
  ],
  [
    { token = "$pr4_failing", fg = "#f38ba8" },
    { token = "$pr4_waiting", fg = "#fab387" },
    { token = "$pr4_passing", fg = "#a6e3a1" },
    { token = "$pr4_draft", fg = "#7f849c" },
    "$pr4",
  ],
  [
    { token = "$pr5_failing", fg = "#f38ba8" },
    { token = "$pr5_waiting", fg = "#fab387" },
    { token = "$pr5_passing", fg = "#a6e3a1" },
    { token = "$pr5_draft", fg = "#7f849c" },
    "$pr5",
  ],
]
```

```sh
herdr server reload-config
```

A session lists the open pull requests and merge requests it takes care of, by project, and herdr
hides the rows left empty:

```text
• api#14
• website#8
```

| Colour | Name | Meaning |
| --- | --- | --- |
| red | `failing` | checks fail, or conflicts |
| orange | `waiting` | checks run, or changes requested |
| green | `passing` | checks pass |
| grey | `draft` | draft, whatever its checks say |
| none | | no checks, or state unknown |

A topic says how many are open, failing and waiting, such as `4 PRs · • 1 · • 2`. A draft
only counts as open.

Topics of the same name in two [scopes](#scopes) stay apart in the side bar, without showing their
scope.

### Pull requests in the browser

`fil browse` opens the pull request of the session on screen. When several are open, it lists them,
in the order and colours of the side bar. Bind it to a key in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+u"
type = "popup"
command = "FIL_BACKEND=herdr ~/.cargo/bin/fil browse"
description = "open a pull request of the session"
```

```sh
herdr server reload-config
```

The command does not get the variables given to the agent: repeat `FIL_DATABASE` there when you set
it.

## herdr-core

[Ovis](https://github.com/ovis-sh/ovis) and the [Herdr app](https://github.com/herdrdev/herdr-app)
display the terminals of [herdr-core](https://github.com/herdrdev/herdr-core). With it, fil lists the
open sessions, opens, closes and reopens them, and sends them messages. A topic is a workspace in
Ovis, and a session a tab in it.

Ovis can also run on herdr: **Settings > Runtime** tells which. On herdr, follow
[Setting up herdr](#setting-up-herdr) instead.

### Setting up herdr-core

It takes herdr-core 0.1.23 or newer, with the `herdr-core` command in the `PATH`. Declare fil with
`FIL_BACKEND=herdr-core`. To Claude Code:

```sh
claude mcp add --scope user fil --env FIL_BACKEND=herdr-core -- ~/.cargo/bin/fil mcp
```

To OpenCode:

```sh
opencode mcp add fil --env FIL_BACKEND=herdr-core -- ~/.cargo/bin/fil mcp
```

Then add a hook to `~/.claude/settings.json`, beside `PostToolUse`. fil does not see the sessions you
open yourself without it:

```json
{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          { "type": "command", "command": "FIL_BACKEND=herdr-core ~/.cargo/bin/fil hook" }
        ]
      }
    ]
  }
}
```

herdr-core sets `HC_TERMINAL_ID`, which tells fil the terminal an agent runs in: leave it unset.

### What differs from herdr

- Pull requests are not shown beside the sessions: ask the agent for those of the topic.
- The Herdr app keeps its own arrangement: a session that joins a topic stays where it is on screen,
  and the space of a topic is named after a directory.
- A Pi session you open yourself is seen only with the
  [fil-pi](https://github.com/therealm-tech/fil-pi) extension, set to the `herdr-core` backend.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0 — see [LICENSE](LICENSE).
