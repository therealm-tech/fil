# fil

[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/therealm-tech/fil/badge)](https://scorecard.dev/viewer/?uri=github.com/therealm-tech/fil) [![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18919/badge)](https://www.bestpractices.dev/projects/18919)

Groups coding-agent sessions by topic, driven by the agents themselves over MCP.

## Description

A topic is any name given to a piece of work: a whole project, or an effort that spans several
repositories. fil remembers which agent sessions belong to it, where each one started and what it
works on.

The user talks to their agent ("this one is for the SBOM rollout", "what is in that topic?") and
the agent calls fil. Parking a topic keeps a note of where the work stands and closes its sessions;
resuming it reopens them with their conversations.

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
- [Claude Code](https://docs.claude.com/en/docs/claude-code).
- [GitHub CLI](https://cli.github.com) and [GitLab CLI](https://gitlab.com/gitlab-org/cli), for the
  forges you use, signed in, to read the state of pull requests and merge requests. For a GitLab
  other than gitlab.com, sign in with `glab auth login --hostname <host>`: fil ignores
  `GITLAB_TOKEN` there.
- [herdr](https://herdr.dev), with its integration for each agent you use, to open and close
  sessions: `herdr integration install claude`, `herdr integration install pi`. Without herdr, fil
  only keeps track of them.

### Installation

Download the archive of your platform from the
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

Or build it, with [mise](https://mise.jdx.dev/installing-mise.html), which installs the Rust
toolchain:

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

The build lands in `~/.cargo/bin`. Then declare fil to Claude Code, for every project, with the path
you installed it at:

```sh
claude mcp add --scope user fil --env FIL_BACKEND=herdr -- ~/.cargo/bin/fil mcp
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
    ]
  }
}
```

#### Pi

[Pi](https://pi.dev) sessions join topics through the
[fil-pi](https://github.com/therealm-tech/fil-pi) extension, which declares fil to Pi: follow its
README instead of `pi mcp add`. With herdr's Pi integration, they are listed, parked, reopened with
their conversation, and get messages, like those of Claude Code. Two things differ:

- `session_start` opens a Claude Code session, whichever agent asks;
- a message waits until the input box is empty, since Pi cannot set a draft aside.

#### OpenCode

[OpenCode](https://opencode.ai) uses the same tools:

```sh
opencode mcp add fil --env FIL_BACKEND=herdr -- ~/.cargo/bin/fil mcp
```

It reads and manages topics, but does not tell fil which session is calling. So its own sessions
cannot join a topic, and `pr_attach` needs the name of one.

### Configuration

Each variable has a flag of the same purpose, listed by `fil --help`, `fil mcp --help` or
`fil browse --help`.

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `FIL_DATABASE` | no | `$XDG_DATA_HOME/fil/fil.db`, or `~/.local/share/fil/fil.db` | SQLite database |
| `FIL_BACKEND` | no | `none` | What displays the sessions: `herdr`, or `none` |
| `FIL_SCOPES` | no | — | Directories whose topics are kept apart, see [Scopes](#scopes) |
| `FIL_LOG_FILTER` | no | `info` | `tracing` filter directive |
| `FIL_LOG_FORMAT` | no | `text` | `text` or `json`, written to stderr |
| `CLAUDE_CODE_SESSION_ID` | no | — | Session the calling agent runs in; Claude Code sets it |
| `HERDR_PANE_ID` | no | — | herdr pane the calling agent runs in; herdr sets it |
| `HERDR_ACTIVE_PANE_ID` | no | — | herdr pane the user looks at, for `fil browse`; herdr sets it |

#### Scopes

Topics of unrelated work, such as two clients, or work and home, are kept apart by the directory a
session starts in. Name the directories in `FIL_SCOPES`, as `name=directory`, separated by commas:

```sh
claude mcp add --scope user fil --env FIL_BACKEND=herdr --env FIL_SCOPES=work=~/work,home=~/personal -- ~/.cargo/bin/fil mcp
```

A session only sees the topics and sessions of its scope, and cannot join a topic of another. Two
scopes can each have a topic of the same name, which stay apart in the side bar without showing
their scope. A name can be given several directories, and the
closest one wins when they are nested. The directories left out share a scope without a name, and so
does everything when `FIL_SCOPES` is not set.

The first session of a scope brings in the topics that already existed, when all their sessions
belong there.

#### Pull requests in the side bar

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

#### Pull requests in the browser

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

The command does not get the variables given to `claude mcp add`: repeat `FIL_DATABASE` there when
you set it.

### Usage

Ask the agent, in a new session:

- "Create a topic for the SBOM rollout, and put this session in it."
- "Group my open sessions on the SBOM rollout in that topic."
- "Which topics do I have?"
- "Open a session in `~/src/api` to discuss its SBOM."
- "Where are the pull requests of this topic?"
- "Tell the other sessions of this topic that the API changed."
- "Ask the API session which format it returns."
- "Park this topic."
- "Back to the SBOM rollout: where was I?"

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0 — see [LICENSE](LICENSE).
