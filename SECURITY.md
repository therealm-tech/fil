# Security policy

## Reporting a vulnerability

Report it through GitHub's
[private vulnerability reporting](https://github.com/therealm-tech/fil/security/advisories/new):
only you and the maintainers see the report.

Never open a public issue, pull request or discussion about a vulnerability: it would be disclosed
before it is fixed.

A useful report holds:

- the version of fil (`fil --version`), or the commit you built it from;
- the steps to reproduce;
- the impact as you see it.

## Supported versions

Fixes ship in a new release; only the latest release is supported.

## Scope

In scope: fil, the workflows of this repository and what they publish. In particular, content that
someone else controls, such as the title or URL of a pull request, the output of a command or a
directory name, that makes fil:

- run a command, or pass `gh`, `glab`, `herdr` or `herdr-core` arguments, that neither the user nor
  their agent asked for;
- send terminal escape sequences to the terminal of the user;
- send a credential, such as `GITLAB_TOKEN`, to a host it is not meant for;
- write a credential to its logs or its database.

Out of scope:

- a vulnerability in a dependency that is already public: report it upstream;
- a program of the same user that reads the topics of another scope: scopes keep work apart, they do
  not protect it;
- an attack that needs an already compromised host or account;
- scanner output with no path to exploitation.

## What happens next

You get a first response within 14 days. The rest is handled on a best-effort basis.

1. The maintainers acknowledge the report.
2. They assess it.
3. A fix is prepared in the advisory's private fork.
4. A release ships the fix.
5. The advisory is published, with a CVE requested through GitHub when the impact warrants one, and
   you are credited unless you prefer otherwise.
