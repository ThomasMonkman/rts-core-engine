# Sourced by the package scripts for macOS and Linux:
# keeps the build machine's paths out of the C/C++ code's debug info.
#
# The dist profile's `trim-paths` remaps the paths rustc writes, but the C and
# C++ the build scripts compile through the `cc` crate (the vendored Luau,
# PL_MPEG, ring's C and assembly) get `-g` from the same profile and would
# record absolute source paths: the home folder, the user name, the checkout.
# The same remaps for clang and GCC, through the CFLAGS/CXXFLAGS cc reads.
# Both apply the last map that matches, so the general one comes first.
# (MSVC's cl.exe has no such option: package-windows.ps1 builds from a short
# path instead; check-build-paths.sh catches whatever is left.)
#
#   repo=<checkout>; . dev/package/build-paths.sh   (dash passes no arguments to `.`)
build_paths_repo=${repo:?set repo to the checkout before sourcing}
build_paths_cargo=${CARGO_HOME:-$HOME/.cargo}
build_paths_maps="-ffile-prefix-map=$HOME=~"
# Crates as <registry>/<crate>-<version>/... (the registry's folder may not
# exist yet on a fresh machine, so not one map per registry).
build_paths_maps="$build_paths_maps -ffile-prefix-map=$build_paths_cargo/registry/src=."
build_paths_maps="$build_paths_maps -ffile-prefix-map=$build_paths_cargo/git/checkouts=."
build_paths_maps="$build_paths_maps -ffile-prefix-map=$build_paths_repo=."
export CFLAGS="${CFLAGS:+$CFLAGS }$build_paths_maps"
export CXXFLAGS="${CXXFLAGS:+$CXXFLAGS }$build_paths_maps"
