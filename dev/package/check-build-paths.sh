#!/bin/sh
# Fails if any file in a package folder holds a path from the build machine:
# the home folder, the user name as a folder, or the checkout. The program and
# its symbols (.pdb, .dSYM) are built to leave none (Cargo.toml's dist
# profile, dev/package/build-paths.sh); this catches whatever slips through,
# e.g. a new C dependency. Run by every package script (Windows through Git
# for Windows' bash) on the folder it is about to zip.
#
#   dev/package/check-build-paths.sh <package folder>
set -eu
dir=$1
repo=$(cd "$(dirname "$0")/../.." && pwd -P)
user=${USER:-${USERNAME:-}}

# Each as written with / and with \ (Windows tools write either), case
# ignored (Windows paths come in any case).
patterns=$(mktemp)
trap 'rm -f "$patterns"' EXIT
add() {
    [ -n "$1" ] || return 0
    printf '%s\n' "$1" | tr '\\' / >>"$patterns"
    printf '%s\n' "$1" | tr / '\\' >>"$patterns"
}
add "$HOME"
add "$repo"
[ -n "${USERPROFILE:-}" ] && add "$USERPROFILE"
# Git for Windows' bash names C:\ /c/: the same folder as C:/...
case $repo in /[a-zA-Z]/*) add "$(echo "$repo" | sed 's|^/\(.\)/|\1:/|')" ;; esac
case $HOME in /[a-zA-Z]/*) add "$(echo "$HOME" | sed 's|^/\(.\)/|\1:/|')" ;; esac
[ -n "$user" ] && add "/$user/"

if found=$(grep -rlaiF -f "$patterns" "$dir"); then
    echo "error: build-machine paths in the package:" >&2
    echo "$found" | sed 's/^/  /' >&2
    echo "matches (first 20):" >&2
    echo "$found" | head -5 | while IFS= read -r f; do
        grep -aoiF -f "$patterns" "$f" | sort | uniq -c | head -20
    done | sed 's/^/  /' >&2
    exit 1
fi
