#!/bin/sh
# Installs RTS Core Engine on Linux or macOS from its newest release: picks the
# download for this computer, checks it against the SHA-256 GitHub gives,
# unpacks it where your user can write (so the engine can update itself) and,
# on Linux, adds it to the applications menu. Attached to every release:
#
#   curl -fsSL https://github.com/ThomasMonkman/rts-core-engine/releases/latest/download/install.sh | sh
#
#   ... | sh -s -- --dir <folder>   install into <folder>
#
# To remove it, delete the folder it names at the end. See docs/guides/updating.md.
set -eu

repo=ThomasMonkman/rts-core-engine
say() { printf '%s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

# (In a function, so that half a script from a broken download does nothing.)
main() {
    dir=
    while [ $# -gt 0 ]; do
        case $1 in
            --dir) [ $# -ge 2 ] || fail "--dir needs a folder"; dir=$2; shift 2 ;;
            *) fail "unknown option $1 (there is --dir <folder>)" ;;
        esac
    done

    case $(uname -s)/$(uname -m) in
        Linux/x86_64) suffix=-linux-x64.tar.gz ;;
        Linux/aarch64 | Linux/arm64) suffix=-linux-arm64.tar.gz ;;
        Darwin/*) suffix=-macos.zip ;;
        *) fail "there's no download for $(uname -s) on $(uname -m)" ;;
    esac
    command -v curl >/dev/null || fail "curl is needed: install it and try again"
    if command -v sha256sum >/dev/null; then sha="sha256sum"; else sha="shasum -a 256"; fi

    if [ -z "$dir" ]; then
        if [ "$suffix" = -macos.zip ]; then
            dir=/Applications
            [ -w "$dir" ] || dir=$HOME/Applications
        else
            dir=${XDG_DATA_HOME:-$HOME/.local/share}/rts-core-engine
        fi
    fi

    say "Looking up the newest release..."
    release=$(curl -fsSL "https://api.github.com/repos/$repo/releases/latest") || fail "couldn't reach GitHub"
    # Each file's name, then its digest, then its address, a line each.
    file=$(printf '%s\n' "$release" | awk -F'"' -v suffix="$suffix" '
        $2 == "name" { name = $4 }
        $2 == "digest" { digest = $4 }
        $2 == "browser_download_url" && name ~ /^rts-core-engine-/ && substr(name, length(name) - length(suffix) + 1) == suffix { print name, digest, $4; exit }')
    [ -n "$file" ] || fail "the newest release has no download for this system yet: try again later, or see https://github.com/$repo/releases"
    # shellcheck disable=SC2086 # three words
    set -- $file
    name=$1 digest=${2#sha256:} url=$3
    [ ${#digest} -eq 64 ] || fail "GitHub gives no SHA-256 for $name, so it can't be checked"

    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    trap 'exit 1' HUP INT TERM
    say "Downloading $name..."
    curl -fL --progress-bar -o "$work/$name" "$url" || fail "the download failed"
    got=$($sha "$work/$name" | cut -d' ' -f1)
    [ "$got" = "$digest" ] || fail "the download is damaged (SHA-256 $got, expected $digest)"

    mkdir "$work/new"
    if [ "$suffix" = -macos.zip ]; then
        app="RTS Core Engine.app"
        ditto -x -k "$work/$name" "$work/new"
        mkdir -p "$dir"
        # The app alone, as it would be dragged there.
        rm -rf "${dir:?}/$app"
        mv "$work/new/"*/"$app" "$dir/$app"
        say "Installed: $dir/$app"
        say "Forged Alliance has no Mac version: the first start asks for a copy of its folder and for FAF's code (github.com/FAForever/fa)."
        return
    fi

    tar -xzf "$work/$name" -C "$work/new"
    # Everything is in one folder, named after the version.
    set -- "$work/new/"*
    new=$1
    # Before anything is replaced: does it start here at all?
    "$new/rts-core-engine" --version >"$work/version" 2>&1 || {
        cat "$work/version" >&2
        fail "it doesn't run on this system: it needs glibc 2.39 or newer (Ubuntu 24.04, Fedora 40, current Arch) and ALSA (libasound2)"
    }
    mkdir -p "$dir"
    # Over an older copy: its logs, restore points and your own files stay.
    # (A running program can't be written to, only replaced.)
    rm -f "$dir/rts-core-engine"
    cp -R "$new/." "$dir/"

    menu=${XDG_DATA_HOME:-$HOME/.local/share}/applications
    mkdir -p "$menu"
    cat >"$menu/rts-core-engine.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=RTS Core Engine
Comment=A Supreme Commander: Forged Alliance engine
Exec="$dir/rts-core-engine"
Path=$dir
Terminal=false
Categories=Game;StrategyGame;
DESKTOP
    say "Installed: $(cat "$work/version") in $dir"
    say "Start it from the applications menu (RTS Core Engine), or with \"$dir/rts-core-engine\""
    say "It finds Forged Alliance from Steam by itself, and asks for what it can't find. It offers new versions from its main menu."
}

main "$@"
