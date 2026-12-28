#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: scripts/release.sh app (<version> | --major | --minor | --patch) [--dry-run]

Bumps the version of fil, commits and tags it, then asks before pushing.
The push publishes the release.

  <version>    a semver version, such as 1.4.0 or 1.4.0-rc1
  --major, --minor, --patch
               increment the version Cargo.toml holds
  --dry-run    say what would be done, and stop

Examples:
  scripts/release.sh app 0.1.0
  scripts/release.sh app --minor
  scripts/release.sh app 1.0.0-rc1 --dry-run
EOF
}

die() {
  echo "error: $*" >&2
  exit 1
}

misused() {
  echo "error: $*" >&2
  usage >&2
  exit 1
}

number='(0|[1-9][0-9]*)'
semver="^${number}\.${number}\.${number}(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$"

artefact=''
target=''
dry_run=false
for argument in "$@"; do
  case "$argument" in
    -h | --help)
      usage
      exit 0
      ;;
    --dry-run) dry_run=true ;;
    --major | --minor | --patch)
      [ -n "$artefact" ] || misused "name the artefact first: app"
      [ -z "$target" ] || misused "give a single version or bump flag"
      target="$argument"
      ;;
    -*) misused "unknown option: $argument" ;;
    *)
      if [ -z "$artefact" ]; then
        artefact="$argument"
      elif [ -z "$target" ]; then
        [[ "$argument" =~ $semver ]] || misused "not a semver version: $argument"
        target="$argument"
      else
        misused "give a single version or bump flag"
      fi
      ;;
  esac
done
[ -n "$artefact" ] || misused "name the artefact: app"
[ "$artefact" = app ] || misused "this repository only releases app, not $artefact"
[ -n "$target" ] || misused "give a version or a bump flag"

cd "$(git rev-parse --show-toplevel)"

current="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)"
[[ "$current" =~ $semver ]] || die "Cargo.toml holds no semver version: $current"
if [[ "$target" == --* ]]; then
  [[ "$current" != *-* ]] || die "$current is a prerelease: give the version instead of $target"
  IFS=. read -r major minor patch <<<"$current"
  case "$target" in
    --major) version="$((major + 1)).0.0" ;;
    --minor) version="${major}.$((minor + 1)).0" ;;
    --patch) version="${major}.${minor}.$((patch + 1))" ;;
  esac
else
  version="$target"
fi
tag="v${version}"
subject="release ${version}"

[ -z "$(git status --porcelain)" ] || die "the working tree is not clean: commit or stash first"
git fetch --quiet --tags origin
default="$(git ls-remote --symref origin HEAD | sed -n 's|^ref: refs/heads/\(.*\)\tHEAD$|\1|p')"
[ -n "$default" ] || die "origin does not say which branch is its default one"
branch="$(git branch --show-current)"
[ "$branch" = "$default" ] || die "releases are cut from ${default}: switch to it"
[ "$(git rev-list --count "HEAD..origin/${branch}")" -eq 0 ] ||
  die "${branch} is behind origin: run git pull --ff-only"
! git rev-parse --quiet --verify "refs/tags/${tag}" >/dev/null || die "the tag ${tag} already exists"

echo "app: ${current} -> ${version}"
if [ "$version" = "$current" ]; then
  echo "commit: none, Cargo.toml already holds ${version}"
else
  echo "commit: ${subject}"
fi
echo "tag: ${tag}"
if [ "$dry_run" = true ]; then
  exit 0
fi

if [ "$version" != "$current" ]; then
  cargo set-version "$version"
  git add Cargo.toml Cargo.lock
  git commit --message "$subject"
fi
git tag --annotate "$tag" --message "$subject"

push=(git push --atomic origin "$branch" "$tag")
reply=''
if [ -t 0 ]; then
  printf 'push %s and %s to origin? this publishes the release. [y/N] ' "$branch" "$tag"
  read -r reply || true
fi
case "$reply" in
  y | Y) "${push[@]}" ;;
  *) echo "not pushed. To publish: ${push[*]}" ;;
esac
