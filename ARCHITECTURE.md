# Architecture

## Overview

fil is one binary. `fil mcp` is an MCP server over stdio that an agent starts with each of its
sessions. The servers share nothing but a SQLite database.

```mermaid
flowchart LR
  user([user]) -->|talks to| agent1[agent session]
  user -->|talks to| agent2[agent session]
  agent1 -->|MCP over stdio| fil1[fil mcp]
  agent2 -->|MCP over stdio| fil2[fil mcp]
  fil1 -->|reads and writes| db[(SQLite)]
  fil2 -->|reads and writes| db
  fil1 -->|opens, closes, reads states| backend[backend]
  fil2 -->|opens, closes, reads states| backend
  backend -->|runs its command| herdr[herdr]
```

## Components

- **Server** ([`src/server.rs`](src/server.rs)): the MCP tools, their wording, and the rules a call
  must meet. The agent is its only user.
- **Store** ([`src/store.rs`](src/store.rs)): topics and sessions in SQLite, and the migrations.
- **Backend** ([`src/backend.rs`](src/backend.rs)): the trait through which fil opens sessions,
  closes them, talks to them and learns their state. `FIL_BACKEND` picks the implementation:
  - `Detached` displays nothing: it refuses to open or close, and leaves every state unknown;
  - `Herdr` ([`src/backend/herdr.rs`](src/backend/herdr.rs)) runs the `herdr` command. A topic is a
    workspace there, and a session a tab in it.

## The contract with the agent

The vocabulary is **topic** and **session**, and nothing else. A session belongs to at most one
topic and starts with none.

| Tool | Effect |
| --- | --- |
| `topic_create` | creates a topic from a name and a goal |
| `topic_list` | lists the topics, and the one of the calling session |
| `topic_show` | gives a topic's sessions; the calling session's topic by default |
| `topic_park` | keeps a note on a topic and closes its open sessions |
| `topic_resume` | gives the note, and reopens the sessions that parking closed |
| `session_assign` | puts a session, the calling one by default, in an existing topic, and moves it there on screen |
| `session_start` | opens a session in any directory, and gives it a brief |
| `session_resume` | reopens one closed session |

A refused call says what to do instead: an unknown topic comes back with the existing ones. The
agent corrects itself without asking the user.

## Parking and resuming

Parking checks every session before it touches one. A session on a turn, or waiting for an answer
only the user can give, refuses the whole call. fil then saves the note and which sessions are
open, and closes them.

The calling session often belongs to the topic it parks. Closing it kills its agent, and the server
with it, so the server answers first and closes the session once the agent's turn is over.

Resuming reopens what parking closed, and nothing else: sessions that were already closed stay
listed, for `session_resume`. A session leaves the list of those to reopen only once it is open, so
resuming again retries the ones that failed. One whose directory is gone, such as a removed git
worktree, is reported: the agent can create it again and resume the session.

A session can stop on a question before it starts, typically whether to trust its directory. fil
never answers: it reports that the user is needed, and a new session gets its brief afterwards.

## Design decisions

- **The agent never learns what displays the sessions.** A name from the display, such as a tab or
  a pane, in a tool, a result or an error would teach the agent to drive it directly, and tie every
  prompt to it. The backend translates states and errors to fil's own words, and logs the original.
- **Rules live in code, judgement in the server's instructions.** What can be checked is refused by
  the server, whatever the agent remembers. When to suggest a topic cannot be checked, so it is
  text, which the client gives the agent with the tools.
- **MCP rather than a command line for the agent.** The tools carry their own documentation, and a
  client can allow reading while asking before a write.
- **SQLite rather than a file per topic.** Several servers write at the same time, one per open
  session, and SQLite serialises them without a daemon.
- **The session id comes from the environment.** Claude Code sets `CLAUDE_CODE_SESSION_ID` for the
  servers it starts, so the agent never has to know or give its own id.

- **fil closes a pane, not a tab.** The user may have split the tab of a session to run something
  beside it, which closing the tab would kill.
- **Assigning a session moves its pane.** herdr moves a pane between workspaces without restarting
  what runs in it, so a session joins its topic in the middle of a turn. The focus follows only when
  the user is looking at that session. The assignment stands even when the move fails.
- **herdr agents carry a name made from the session id.** herdr learns the id itself from a hook,
  which has not run while the agent asks to trust its directory. The name identifies the session
  meanwhile.

## Invariants and constraints

- Topic names are unique, whatever the case of their ASCII letters.
- A session is known only once it was assigned, by itself. An id fil never saw is refused.
- Opening the database, migrations included, happens one process at a time, under a file lock next
  to it. SQLite alone lets two processes that open a new database at once fail each other.
- Logs go to stderr: stdout carries the protocol.

## Limitations

- Sessions are Claude Code's: `Herdr` starts no other agent.
- A session open outside the backend, such as in another terminal, reads as closed.
- A brief waiting for the user is lost if the session that wrote it closes first.
- An agent that does not set `CLAUDE_CODE_SESSION_ID` can read topics, but cannot assign its own
  session.
- A sub-agent shares its parent's server and id: what it does counts as its parent's.
- The id is read when the server starts. A client that changed session under a running server would
  still be seen as the first one.
