#!/bin/sh
# Writes dev/package/THIRD-PARTY-LICENSES.txt, the notices for the
# third-party code in the packaged program: every Rust crate it links
# (cargo-about, configured by about.toml, from the dev/package/about.hbs
# template), then the vendored C/C++ (dev/package/vendored-licenses). The
# package scripts run it on every build, so the notices always match
# Cargo.lock; the file is generated, not committed (.gitignore).
#
# Needs cargo-about 0.9.2 (CI pins the same version, .github/workflows/release.yml):
#   cargo install --locked --features cli cargo-about@0.9.2
set -e
cd "$(dirname "$0")/../.."
out=dev/package/THIRD-PARTY-LICENSES.txt
if ! cargo about --version >/dev/null 2>&1; then
    echo "error: cargo-about is needed for the licence notices:" >&2
    echo "  cargo install --locked --features cli cargo-about@0.9.2" >&2
    exit 1
fi
cargo about generate dev/package/about.hbs -o "$out"
{
    echo
    echo "Vendored libraries (not crates)"
    echo "==============================="
    for f in dev/package/vendored-licenses/*.txt; do
        echo
        echo "------------------------------------------------------------------------------"
        cat "$f"
    done
} >> "$out"
# One line ending throughout (some licence texts come with CRLF).
perl -pi -e 's/\r$//' "$out"
echo "wrote $out"
