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
  fil1 -->|asks for session states| backend[backend]
  fil2 -->|asks for session states| backend
```

## Components

- **Server** ([`src/server.rs`](src/server.rs)): the MCP tools, their wording, and the rules a call
  must meet. The agent is its only user.
- **Store** ([`src/store.rs`](src/store.rs)): topics and sessions in SQLite, and the migrations.
- **Backend** ([`src/backend.rs`](src/backend.rs)): the trait through which fil learns whether a
  session is open. `Detached`, the only implementation, knows of no display and leaves every state
  unknown.

## The contract with the agent

The vocabulary is **topic** and **session**, and nothing else. A session belongs to at most one
topic and starts with none.

| Tool | Effect |
| --- | --- |
| `topic_create` | creates a topic from a name and a goal |
| `topic_list` | lists the topics, and the one of the calling session |
| `topic_show` | gives a topic's sessions; the calling session's topic by default |
| `session_assign` | moves a session, the calling one by default, to an existing topic |

A refused call says what to do instead: an unknown topic comes back with the existing ones. The
agent corrects itself without asking the user.

## Design decisions

- **The agent never learns what displays the sessions.** A name from the display, such as a tab or
  a pane, in a tool, a result or an error would teach the agent to drive it directly, and tie every
  prompt to it. The backend translates to `SessionState`, and only that crosses the trait.
- **Rules live in code, judgement in the server's instructions.** What can be checked is refused by
  the server, whatever the agent remembers. When to suggest a topic cannot be checked, so it is
  text, which the client gives the agent with the tools.
- **MCP rather than a command line for the agent.** The tools carry their own documentation, and a
  client can allow reading while asking before a write.
- **SQLite rather than a file per topic.** Several servers write at the same time, one per open
  session, and SQLite serialises them without a daemon.
- **The session id comes from the environment.** Claude Code sets `CLAUDE_CODE_SESSION_ID` for the
  servers it starts, so the agent never has to know or give its own id.

## Invariants and constraints

- Topic names are unique, whatever the case of their ASCII letters.
- A session is known only once it was assigned, by itself. An id fil never saw is refused.
- Opening the database, migrations included, happens one process at a time, under a file lock next
  to it. SQLite alone lets two processes that open a new database at once fail each other.
- Logs go to stderr: stdout carries the protocol.

## Limitations

- An agent that does not set `CLAUDE_CODE_SESSION_ID` can read topics, but cannot assign its own
  session.
- A sub-agent shares its parent's server and id: what it does counts as its parent's.
- The id is read when the server starts. A client that changed session under a running server would
  still be seen as the first one.
