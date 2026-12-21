#!/usr/bin/env bash
# Installs a tool at the exact version pinned in tools/Cargo.toml into .tools/, unless that version is
# already there, then prints the path of the requested binary.
#
# Usage: scripts/install-tool.sh <crate> <binary> [cargo install options...]
set -euo pipefail
cd "$(dirname "$0")/.."

crate=$1
binary=$2
shift 2
version=$(sed -nE "s/^${crate} = \"=([^\"]+)\"\$/\1/p" tools/Cargo.toml)
[[ -n "$version" ]] || { echo "No exact $crate version in tools/Cargo.toml" >&2; exit 1; }

marker=.tools/versions/$crate
if [[ "$(cat "$marker" 2>/dev/null)" != "$version" || ! -x .tools/bin/$binary ]]; then
  echo "Installing $crate $version into .tools/" >&2
  cargo install --quiet "$crate" --version "=$version" --root .tools "$@" >&2
  mkdir -p .tools/versions
  echo "$version" > "$marker"
fi
echo ".tools/bin/$binary"
