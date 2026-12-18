#!/bin/sh
# Builds the macOS download: dist/rts-core-engine-<version>-macos.zip, holding
# "RTS Core Engine.app" (one binary for Apple silicon and Intel, ad-hoc signed),
# README.txt, LICENSE.txt, THIRD-PARTY-LICENSES.txt and stress-tests/. See docs/guides/packaging.md.
#
#   dev/package/package-macos.sh [dist|release] [universal|native]
set -eu
profile=${1:-dist}
arches=${2:-universal}
repo=$(cd "$(dirname "$0")/../.." && pwd)
cd "$repo"

# The licence notices, regenerated on every build so they match Cargo.lock
# (first: it fails fast without cargo-about).
dev/package/third-party-licenses.sh

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
commit=$(git rev-parse --short HEAD)
name="rts-core-engine-$version-$commit-macos"
export CARGO_TARGET_DIR="$repo/target/package"
# Package with the default toolchain linker even where a user config links
# with ld64.lld (docs/guides/running.md): with --target, build scripts (host
# artifacts) get that linker but not the target's `-C linker-flavor=ld64.lld`
# rustflag, so they hand lld cc-style arguments and fail. RUSTFLAGS replaces
# config rustflags outright (an empty per-target env var would be merged with
# them, not replace them).
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=cc
export RUSTFLAGS=""
# The symbols in a .dSYM beside each binary (dsymutil, run by rustc), merged
# into one for the universal binary below.
profile_env=$(echo "$profile" | tr a-z- A-Z_)
export "CARGO_PROFILE_${profile_env}_SPLIT_DEBUGINFO=packed"
# No build-machine paths in the C/C++ code's debug info.
. dev/package/build-paths.sh "$repo"

if [ "$arches" = universal ]; then
    targets="aarch64-apple-darwin x86_64-apple-darwin"
    rustup target add $targets >/dev/null
else
    targets=$(rustc -vV | sed -n 's/^host: //p')
fi
bins=""
dwarfs=""
target_args=""
for t in $targets; do
    target_args="$target_args --target $t"
done
# One cargo invocation for all arches: one dependency DAG, one jobserver, so
# rustc processes float across cores instead of each arch owning half.
MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --profile "$profile" --bin rts-core-engine $target_args
for t in $targets; do
    bins="$bins $CARGO_TARGET_DIR/$t/$profile/rts-core-engine"
    dwarfs="$dwarfs $(ls -d "$CARGO_TARGET_DIR/$t/$profile/rts-core-engine.dSYM/Contents/Resources/DWARF/"* | head -1)"
done

out="$repo/dist/$name"
app="$out/RTS Core Engine.app"
rm -rf "$out" "$out.zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# shellcheck disable=SC2086
lipo -create -output "$app/Contents/MacOS/rts-core-engine" $bins
# The symbols: one .dSYM for both arches, beside the binary, where a crash's
# backtrace looks for it (std's backtrace matches it by UUID). The binary
# itself is stripped: the .dSYM has everything a backtrace needs.
dsym="$app/Contents/MacOS/rts-core-engine.dSYM"
mkdir -p "$dsym/Contents/Resources/DWARF"
# shellcheck disable=SC2086
lipo -create -output "$dsym/Contents/Resources/DWARF/rts-core-engine" $dwarfs
cat > "$dsym/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>com.apple.xcode.dsym.dev.rts-core-engine</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundlePackageType</key><string>dSYM</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
</dict>
</plist>
PLIST
strip "$app/Contents/MacOS/rts-core-engine"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"
cp dev/package/THIRD-PARTY-LICENSES.txt "$app/Contents/Resources/THIRD-PARTY-LICENSES.txt"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.rts-core-engine</string>
  <key>CFBundleName</key><string>RTS Core Engine</string>
  <key>CFBundleDisplayName</key><string>RTS Core Engine</string>
  <key>CFBundleExecutable</key><string>rts-core-engine</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>© Thomas Monkman; GNU GPL v3 or later, see LICENSE.txt</string>
  <key>NSLocalNetworkUsageDescription</key><string>LAN games: finding and joining games on your local network.</string>
</dict>
</plist>
PLIST
# Ad-hoc signature: Apple silicon won't run unsigned code at all. Without a
# Developer ID and notarisation, Gatekeeper still asks on first open
# (README.txt says how).
codesign --force --deep --sign - "$app"
cp dev/package/README.txt "$out/README.txt"
cp LICENSE "$out/LICENSE.txt"
# Play FAF / FAF Co-op / LOUD / Base Game.command: --game-type in one double-click.
cp dev/package/launchers/macos/*.command "$out/"
cp dev/package/THIRD-PARTY-LICENSES.txt "$out/THIRD-PARTY-LICENSES.txt"
dev/package/stress-tests.sh "$out/stress-tests"
dev/package/check-build-paths.sh "$out"
# No extended attributes or resource forks: ditto would store them as `._*`
# files beside each file (macOS tags generated files with com.apple.provenance).
(cd "$repo/dist" && ditto -c -k --norsrc --noextattr --keepParent "$name" "$name.zip")
echo "$out.zip"
