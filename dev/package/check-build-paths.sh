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
[ -d "$dir" ] || { echo "check-build-paths: no folder $dir" >&2; exit 1; }

# Windows can't be checked on CI: MSVC's linker records every object and
# library it links by full path, and its compiler every C/C++ source, with no
# option to remap them (as clang's and GCC's -ffile-prefix-map do). On GitHub's
# runners those are only the runner's own paths (D:\a\rts-core-engine\...,
# C:\Users\runneradmin\...); a Windows package built anywhere else still fails
# here if it holds that machine's home folder or user name.
if [ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_OS:-}" = Windows ]; then
    echo "check-build-paths: GitHub's Windows runner, its paths are allowed"
    exit 0
fi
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
# The user name as a folder. Windows-style, case ignored; Unix-style, case
# kept: the program holds the repository's URL, github.com/ThomasMonkman/...
[ -n "$user" ] && printf '%s\n' "\\$user\\" >>"$patterns"
exact=$(mktemp)
trap 'rm -f "$patterns" "$exact"' EXIT
[ -n "$user" ] && printf '%s\n' "/$user/" >>"$exact"

found=$( (grep -rlaiF -f "$patterns" "$dir"; grep -rlaF -f "$exact" "$dir") | sort -u)
if [ -n "$found" ]; then
    echo "error: build-machine paths in the package:" >&2
    echo "$found" | sed 's/^/  /' >&2
    # The strings that hold them, most common first.
    echo "$found" | head -5 | while IFS= read -r f; do
        echo "$f:"
        LC_ALL=C tr -c '[:print:]' '\n' <"$f" | (grep -iF -f "$patterns"; grep -F -f "$exact") |
            sed 's/\(.\{160\}\).*/\1.../' | sort | uniq -c | sort -rn | head -40
    done | sed 's/^/  /' >&2
    exit 1
fi
