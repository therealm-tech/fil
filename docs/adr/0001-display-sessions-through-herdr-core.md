# 0001. Display sessions through herdr-core

- **Status**: accepted
- **Date**: 2026-12-28

## Context

fil opens, groups and closes sessions through the `herdr` command only. Ovis can run on herdr-core
instead of herdr, and the Herdr app always does. herdr-core is another server, with a protocol of
its own, and nothing bridges the two: a session opened in one does not exist in the other.

herdr-core only knows terminals and their labels. Each client arranges them: Ovis by their labels,
the Herdr app in a document it writes to herdr-core, after it placed each terminal once by its
labels.

## Decision

We add a backend for herdr-core itself, `FIL_BACKEND=herdr-core`, rather than one per client. It
speaks the protocol through `herdr-core connect`, and says the topic, the tab and the session of a
terminal in labels. A `SessionStart` hook of Claude Code labels the sessions fil did not open.

## Consequences

- One backend serves every client that groups terminals by their labels.
- The state of a session comes from the agent itself, without an integration to install.
- The user has a second hook to declare, without which the sessions they open are not seen.
- fil depends on a protocol in version 0, and on two labels that belong to Ovis.
- Under the Herdr app, a session on screen is not moved to its topic.
- No client has a place for pull requests, so they are not shown beside the sessions.

## Alternatives considered

- **A backend for Ovis**: it would work on both of its engines, but leave the Herdr app out, and need
  Ovis to run.
- **Writing the document of the Herdr app**: sessions would move there too, but its format is internal
  and shared with a running app that writes it at the same time.
- **The subcommands of `herdr-core`**: they leave labels out of what they list, and styles out of the
  screen.
