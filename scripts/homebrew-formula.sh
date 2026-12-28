#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: scripts/homebrew-formula.sh <version> <checksums>

Prints the Homebrew formula of a release.

  <version>     the version released, such as 1.4.0
  <checksums>   its SHA256SUMS file

Example:
  scripts/homebrew-formula.sh 1.4.0 dist/SHA256SUMS > fil.rb
EOF
}

if [ "$#" -ne 2 ]; then
  usage >&2
  exit 1
fi
version="$1"
checksums="$2"

archive() {
  local name="fil-$1.tar.gz" sum
  sum="$(awk -v name="$name" '$2 == name { print $1 }' "$checksums")"
  if [[ ! "$sum" =~ ^[0-9a-f]{64}$ ]]; then
    echo "error: ${checksums} holds no checksum of ${name}" >&2
    exit 1
  fi
  printf '      url "https://github.com/therealm-tech/fil/releases/download/v%s/%s"\n' "$version" "$name"
  printf '      sha256 "%s"' "$sum"
}

# Assigned one by one: a failure inside the heredoc would not stop the script.
macos_arm="$(archive aarch64-apple-darwin)"
macos_intel="$(archive x86_64-apple-darwin)"
linux_arm="$(archive aarch64-unknown-linux-musl)"
linux_intel="$(archive x86_64-unknown-linux-musl)"

cat <<EOF
class Fil < Formula
  desc "Groups coding-agent sessions by topic, driven by the agents over MCP"
  homepage "https://github.com/therealm-tech/fil"
  version "${version}"
  license "Apache-2.0"

  on_macos do
    on_arm do
${macos_arm}
    end
    on_intel do
${macos_intel}
    end
  end

  on_linux do
    on_arm do
${linux_arm}
    end
    on_intel do
${linux_intel}
    end
  end

  def install
    bin.install "fil"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/fil --version")
  end
end
EOF
