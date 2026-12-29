# Architecture

## Overview

fil is one binary. `fil mcp` is an MCP server over stdio that an agent starts with each of its
sessions. The servers share nothing but a SQLite database. `fil hook` is a short-lived process that
Claude Code runs after each command of an agent, and when a session starts. `fil browse` is one too, which the user runs from a
key of what displays the sessions.

```mermaid
flowchart LR
  user(["user"]) -->|"talks to"| agent1["agent session"]
  user -->|"talks to"| agent2["agent session"]
  agent1 -->|"MCP over stdio"| fil1["fil mcp"]
  agent2 -->|"MCP over stdio"| fil2["fil mcp"]
  fil1 -->|"reads and writes"| db[("SQLite")]
  fil2 -->|"reads and writes"| db
  fil1 -->|"opens, closes, reads states"| backend["backend"]
  fil2 -->|"opens, closes, reads states"| backend
  backend -->|"runs its command"| herdr["herdr"]
  backend -->|"speaks its protocol"| herdr_core["herdr-core"]
  agent1 -.->|"after each command, at each start"| hook["fil hook"]
  hook -->|"records opened pull requests"| db
  hook -->|"labels the terminal with its session"| herdr_core
  fil1 -->|"reads pull requests with gh and glab"| forges["GitHub, GitLab"]
  user -.->|"presses a key"| browse["fil browse"]
  browse -->|"reads pull requests of the session"| db
  browse -->|"asks which session is on screen"| backend
  browse -->|"reads which are open"| forges
```

## Components

- **Server** ([`src/server.rs`](src/server.rs)): the MCP tools, their wording, and the rules a call
  must meet. The agent is its only user.
- **Scopes** ([`src/scope.rs`](src/scope.rs)): which scope a directory belongs to, as the user
  configures it.
- **Store** ([`src/store.rs`](src/store.rs)): topics and sessions in SQLite, and the migrations.
- **Backend** ([`src/backend.rs`](src/backend.rs)): the trait through which fil opens sessions,
  closes them, talks to them and learns their state. `FIL_BACKEND` picks the implementation:
  - `Detached` displays nothing: it refuses to open or close, and leaves every state unknown;
  - `Herdr` ([`src/backend/herdr.rs`](src/backend/herdr.rs)) runs the `herdr` command. A topic is a
    workspace there, and a session a tab in it;
  - `HerdrCore` ([`src/backend/herdr_core.rs`](src/backend/herdr_core.rs)) speaks the protocol of
    herdr-core through `herdr-core connect`. A session is a terminal there, whose labels say its
    topic. See [ADR-0001](docs/adr/0001-display-sessions-through-herdr-core.md).

- **Hook** ([`src/hook.rs`](src/hook.rs)): finds, in what Claude Code reports of a command, the pull
  requests it opened, and tells `HerdrCore` which session starts in a terminal.
- **Background** ([`src/background.rs`](src/background.rs)): finds the pull requests of commands that
  went on in the background, in what they write.
- **Forge** ([`src/forge.rs`](src/forge.rs)): the trait through which fil reads the title, checks,
  review and conflicts of pull requests. `Forges` asks GitHub with `gh`, and each GitLab instance
  with `glab`, at the same time and for several of them per request.
- **Glance** ([`src/glance.rs`](src/glance.rs)): the pull requests that the user sees under
  sessions and topics.
- **Browse** ([`src/browse.rs`](src/browse.rs)): opens a pull request of the session on screen in the
  browser, and lists them when several are open.

## The contract with the agent

The vocabulary is **topic** and **session**, and nothing else. A session belongs to at most one
topic and starts with none.

| Tool | Effect |
| --- | --- |
| `topic_create` | creates a topic from a name and a goal |
| `topic_list` | lists the topics, and the one of the calling session; the finished ones only when asked for |
| `topic_show` | gives a topic's sessions and pull requests; the calling session's topic by default |
| `topic_update` | changes the name, the goal or the note of a topic, the calling session's by default, and closes nothing |
| `topic_park` | keeps a note on a topic and closes its open sessions |
| `topic_finish` | takes a topic out of the list, closes its open sessions, and reports the pull requests still open |
| `topic_resume` | brings a parked or finished topic back: gives the note, and reopens the sessions that were closed with it |
| `session_list` | lists the open sessions, those without a topic included |
| `session_assign` | puts a session, the calling one by default, in an existing topic, and moves it there on screen |
| `session_unassign` | takes an open session, the calling one by default, out of its topic, and away from it on screen |
| `pr_attach` | says which session takes care of a pull request, the calling one by default |
| `pr_detach` | takes a pull request out of its topic, and away from its session |
| `session_start` | opens a session in any directory, and gives it a brief |
| `session_resume` | reopens one closed session |
| `session_close` | closes one session of a topic, the calling one by default |
| `session_done` | keeps what came out of the calling session, tells the session that opened it, and closes it when it was opened to close by itself |
| `session_send` | gives a message to the other sessions of a topic, or to some by id |

A refused call says what to do instead: an unknown topic comes back with the existing ones. The
agent corrects itself without asking the user.

## Scopes

A topic belongs to a scope, and its name is unique there only. The scope of a session is that of its
topic, or else that of its directory. So a session of a topic keeps its scope in a directory outside
all of them, such as a git worktree.

The server looks everything up in the scope of the calling session. A topic or a session of another
one is refused as if it did not exist, and a pull request or a directory of another one is refused
too. The agent has nothing to choose, so it cannot mix two scopes up.

A session taken out of its topic gets the scope of its directory back. When that is another one, no
session of the topic's scope sees it any more, and the answer says so.

## Updating a topic

Work drifts from what a topic was created for, and a machine can stop before the topic is parked. So
its name, goal and note can change at any time, its sessions still at work.

The display carries the name of the topic, so a new name goes to the database first, then to the
display, and stands even when the display does not follow: the answer says so. The other servers of the
topic read its name from the database each time they need it, so none puts the former one back.

## Parking, finishing and resuming

Parking checks every session before it touches one. A session on a turn, or waiting for an answer
only the user can give, refuses the whole call. fil then saves the note and which sessions are
open, and closes them.

`session_close` closes one session under the same rule, and leaves the rest of its topic open. The
session stays listed for `session_resume`, and resuming the topic does not reopen it. One without a
topic is refused: fil keeps no trace of it, so it could not reopen it.

The calling session often belongs to the topic it parks, or closes itself. Closing it kills its
agent, and the server with it, so the server answers first and closes the session once the agent's
turn is over.

Finishing a topic closes its sessions under the same rules, and marks it as finished. Nothing is
deleted: its sessions, pull requests and note stay. A note is optional, since a finished topic has
nothing left to hand over, and without one the topic keeps the note it has. The answer lists the pull
requests still open, and those that could not be read. They do not hold the topic back: the user may
well be done with a topic whose last pull request waits for somebody else.

A finished topic takes nothing new: assigning or starting a session there, attaching a pull request to
it or parking it is refused until `topic_resume` brings it back. Otherwise work would go on in a topic
that no list shows. Its name stays taken, and creating a topic under it, or renaming one to it, is
refused too: the user says whether it is the same work. `session_resume` still opens one of its
sessions, to read a conversation again, and leaves it finished.

Resuming reopens what parking or finishing closed, and nothing else: sessions that were already closed stay
listed, for `session_resume`. Each one reopens with the agent it ran, Claude Code or Pi. A session
leaves the list of those to reopen only once it is open, so resuming again retries the ones that
failed. One whose directory is gone, such as a removed git worktree, is reported: the agent can
create it again and resume the session.

A session can stop on a question before it starts, typically whether to trust its directory. fil
never answers: it reports that the user is needed, and a new session gets its brief afterwards.

## Sessions that are done

A session opened with `session_start` does not know that another one opened it, so fil adds to its
brief when to call `session_done`. The call keeps a report with the session, for `topic_show`, and
sends it to the session that opened it. The report stands when that one is closed.

What the session suggests doing next goes with its report, under a heading that leaves the decision to
the user: the session that gets it would otherwise lose the ideas in the report, or act on them. It
does not keep the session open, since the report holds the context to decide.

Being done closes nothing: a pull request can still get a review, and only the user knows whether they
want more. When they ask beforehand, `session_start` takes `auto_close`, and fil closes the session
once its turn is over, whatever becomes of the one that opened it. Both need a topic, without which fil
keeps no trace of the session.

A session that works again is no longer done, so its server takes the report back when it sees it on a
turn after a rest. Resuming the session with `session_resume` does too, and drops `auto_close`: the
user has more to say to it, and it must not close on them. Resuming its topic keeps both.

## Messages between sessions

A message says which session wrote it, and that it is not the user speaking: the agent that reads it
would otherwise take it for an instruction, or an approval, of theirs. It also says whether an answer
is expected, and an answer never expects one, so that two agents do not keep a conversation going.

Claude Code queues a message it gets while it works. One for a session that waits for the user goes
once they have answered. An answer comes back as a message too, and the sender does not wait for it.

Both backends type the message in the session, where the user may be writing. They read the input box on the
screen first, and have Claude Code stash a draft, which comes back once the message is gone. What
cannot be stashed that way, such as a shell command, makes the message wait. So does any draft in Pi,
which has no stash.

## Pull requests

A pull request belongs to the session that opened it, and so to the topic of that session. It is
recorded even while the session has no topic, and follows it into one. One that a session did not
open, such as a bot's, is handed to it with `pr_attach`. Attached to a topic from a session outside
it, a pull request belongs to the topic alone.

Claude Code runs the hook as soon as a command moves to the background, before it has opened anything,
and no hook once it is over. So the hook stores the file the command writes to, and every server reads
those files every ten seconds. A file is left once it is gone, or an hour after its last line.

A session taken out of its topic leaves with the pull requests that follow it, and brings them into
its next one. Those that belong to the topic alone stay. A pull request detached from its topic also
leaves the session that opened it: that link alone would put it back in the topic. fil remembers that
it was detached, since its URL can show up again in what a command writes. Only `pr_attach` brings it
back.

The server of each session shows two things to the user: the open pull requests of the session, and a
summary of its topic. It looks for new ones every ten seconds, and reads their state every minute.
It also names a session that has no name, and takes back the report of one that works again.
What it shows expires by itself, so none of it outlives the server by more than five minutes. No
process runs beside the sessions, and a topic without an open session has no summary.

Only the URL is stored. The rest is read each time a topic is shown, and a pull request that cannot
be read has an unknown state: the topic is shown all the same.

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
  servers it starts, so the agent never has to know or give its own id. The variable goes stale when
  the user resumes another conversation or clears this one, since the server keeps running. So the
  server asks the backend which session it serves before each call, and every ten seconds.

- **fil closes a pane, not a tab.** The user may have split the tab of a session to run something
  beside it, which closing the tab would kill.
- **Assigning a session moves its pane.** herdr moves a pane between workspaces without restarting
  what runs in it, so a session joins its topic in the middle of a turn. The focus follows only when
  the user is looking at that session. The assignment stands even when the move fails.
- **A session taken out of its topic gets a place of its own.** It is where `session_start` opens one
  without a topic. A session the user had already moved away from its topic stays where it is. As for
  an assignment, the session is out of the topic even when the move fails.
- **Only an open session leaves its topic for none.** The database would forget a closed one, and
  nothing could reopen it, so the call is refused. The calling session is open by definition, even
  where the backend does not see it. Without a backend nothing tells, so the call goes through.
- **A workspace is named after its topic alone.** Showing the scope would repeat it on every line,
  when two topics of the same name are rare. The scope is a side bar token that no row shows. herdr
  forgets it when it restarts, and the first session of the topic to look for its workspace puts it
  back, starting with the workspace it is in.
- **Renaming a topic renames the place its sessions are in, and moves none.** With herdr, fil renames
  the workspace that has the former name, the one where sessions of the topic are when several have
  it. With herdr-core, it changes `fil.topic` on the terminals of the topic, and the name of the space
  on every terminal in it: Ovis takes that name from any of them, those the user opened beside a
  session included. A name the user gave stays.
- **fil names a tab only while it has a number.** A session the user opens or resumes by hand gets
  the number herdr gives. It takes the title it has in its topic, or else what the agent says it
  works on. A name the user gave stays.
- **A hook records pull requests, not the agent.** An agent forgets to report them, and a sub-agent
  has no reason to. Claude Code gives the hook the session of the user in both cases.
- **The database keeps the agent of each session.** Once a session is closed, nothing else tells
  whether Claude Code or Pi can reopen it. fil reads it from the backend when the session is assigned,
  and again before it closes the session. Without an answer, it takes a session for one of Claude
  Code.
- **The calling agent says which one it is.** Claude Code and Pi name themselves when they connect to
  the server, so `session_start` opens the same one even when the backend does not see the calling
  session, or its integration is missing.
- **The id of a Pi session comes from a file name.** herdr's Pi integration reports the file of the
  conversation, not its id, and Pi names that file `<date>_<id>.jsonl`.
- **The screen tells whether Pi is ready.** herdr takes Pi for ready while it asks whether to trust the
  directory. Without an input box on the screen, fil reports that the user is needed.
- **The database holds only sessions that have a topic.** The others are read from the backend when
  asked for, so any open session can be assigned, from any other, under the title its tab shows.
- **A key opens a pull request, not a click.** herdr shows the side bar values as plain text, without
  links or actions. The key opens a popup, since a list needs a terminal to choose from.
- **`fil browse` keeps what it cannot read.** A pull request whose state is unknown may be open, so it
  is offered like the others.
- **`GITLAB_TOKEN` only goes to gitlab.com.** `glab` sends it to any host it is asked about, instead of
  the token it holds for that host. fil hides it from `glab` for every other instance.
- **herdr agents carry a name made from the session id.** herdr learns the id itself from a hook,
  which has not run while the agent asks to trust its directory. The name identifies the session
  meanwhile.

- **herdr-core holds terminals, and labels say the rest.** It has no workspaces or tabs. Its clients
  group terminals by the labels `herdr.space` and `herdr.tab`, and Ovis reads the names from
  `ovis.workspace` and `ovis.tab`. fil writes the same ones, so it needs nothing from the client on
  screen. `fil.topic` and `fil.scope` find the space of a topic, even once the user renamed it.
- **fil leaves the arrangement of the Herdr app alone.** The app keeps it in a document of its own,
  whose format is internal, and ignores the labels of a terminal it has placed.
- **A label names the session of a herdr-core terminal.** herdr-core does not know it. `HerdrCore`
  writes it on the sessions it opens, and the `SessionStart` hook on the others, and again when the
  user clears or resumes a conversation. Claude Code runs that hook, and fil-pi does for Pi. In the
  middle of a turn the hook is that of another agent, which a command of the first one runs, so it is
  ignored.
- **The state of a herdr-core session is what its agent reports.** Claude Code and Pi report it to
  their terminal. An agent that left its shell behind reports nothing, so its session is closed.
- **fil attaches to a herdr-core terminal to read its input box.** The text herdr-core gives has no
  styles, which alone tell a draft from a suggestion. It would also add a message to a draft left
  alone for a minute, and submit both, so fil sets the draft aside itself.

## Invariants and constraints

- Topic names are unique in a scope, whatever the case of their ASCII letters.
- A session is known only once it was assigned. An id that is neither known nor that of an open
  session is refused.
- Opening the database, migrations included, happens one process at a time, under a file lock next
  to it. SQLite alone lets two processes that open a new database at once fail each other.
- Logs go to stderr: stdout carries the protocol.

## Limitations

- The topics of a scope that is renamed, or no longer configured, are out of reach until its name is
  configured again.
- After herdr restarts, two topics of the same name in different scopes can swap workspaces, when a
  session is opened in one of them before any session of the other is back.
- herdr knows the workspace of a topic by its name alone. Once the user has named it otherwise, the
  next session of the topic opens in another one, and so it can when another workspace already has the
  name of a topic without a scope.
- Scopes keep work apart, they do not protect it: every topic is in one database, which any program
  of the user can read.
- The hook sees `gh pr create` and `glab mr create`, when their URL is printed alone on its line. A
  pull request opened another way joins a topic with `pr_attach`.
- Pull requests of a GitHub other than github.com are listed with an unknown state.
- An approved merge request reads as one without a review: GitLab only says what is missing.
- `session_start` opens a session of the calling agent, or of the one it is asked for. OpenCode
  sessions cannot be opened: called from one, it opens Claude Code.
- A Pi session joins a topic with the [fil-pi](https://github.com/therealm-tech/fil-pi) extension.
- Without herdr's Pi integration, a Pi session that fil did not open reads as closed.
- No client of herdr-core shows pull requests beside a session: `HerdrCore` shows none.
- Under the Herdr app, a session that joins a topic is not moved, and a space has the name of a
  directory.
- `HerdrCore` does not see the sessions of the other machines of a herdr-core. It sees a Pi session
  that fil did not open only when the fil-pi extension runs the hook.
- Pi looks a conversation up in the directory of the session, and starts an empty one under the same id
  when it is not there.
- A session open outside the backend, such as in another terminal, reads as closed.
- A brief or a message waiting for the user is lost if the session that wrote it closes first.
- A turn that starts and ends between two looks of the server, ten seconds apart, leaves a session done.
- A message can mix with what the user types in the instant between the look at the input box and
  its arrival.
- Messages rely on the look of each agent's input box, and on the `ctrl+s` shortcut of Claude Code. When fil does not
  recognise the box, the message waits.
- An agent that does not set `CLAUDE_CODE_SESSION_ID` can read topics, but cannot assign its own
  session.
- A sub-agent shares its parent's server and id: what it does counts as its parent's.
- Without a backend, or outside it, a server serves the session its agent started with, even after
  the user resumes another conversation in it.
