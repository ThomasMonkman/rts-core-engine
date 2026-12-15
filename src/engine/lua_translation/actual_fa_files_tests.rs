//! Regression over the actual FAF Lua files: run the full `translate()`
//! pipeline over every `*.lua` in FAF's Lua (`test_data::require_fa_dir`) and
//! assert the bitwise rewrite never turns *parseable* input into *unparseable*
//! output (Lua 5.3 + Luau grammar), and never panics.
//!
//! We compare parseability before vs. after the bitwise pass rather than
//! requiring every output to parse, so that any file which is already invalid
//! Lua before translation (an unrelated quirk) doesn't mask a real regression.
//!
//! Scans the full FAF tree, so it is `#[ignore]` by default.
//!
//! Run with:  cargo test -p rts-core-engine actual_fa_files -- --ignored --nocapture

use super::{hash_comment, neq, prealloc, strip_bom, translate};
use full_moon::LuaVersion;
use std::path::{Path, PathBuf};

fn lua_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            lua_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "lua") {
            out.push(p);
        }
    }
}

/// `--script` files are translated as game Lua (`engine/session.rs`), so the
/// repo's own scripts must be written in it: they compile once translated,
/// and none uses Luau's `#` (a comment to the game) or `^` (XOR to the game:
/// `math.pow`), which the translation would change without an error.
#[test]
fn repo_scripts_are_game_lua() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lua = mlua::Lua::new();
    let mut failures = Vec::new();
    for (dir, own) in [("dev/scenes", true), ("dev/audit", true), ("tests/scenarios", true), ("dev/probes/maps", false)] {
        let mut files = Vec::new();
        lua_files(&root.join(dir), &mut files);
        assert!(!files.is_empty(), "no scripts under {dir}");
        for f in files {
            // A probe's body; its map files load through the VFS, and some
            // probes carry files that are bad syntax on purpose.
            if !own && f.file_name().is_none_or(|n| n != "probe.lua") {
                continue;
            }
            let source = std::fs::read_to_string(&f).unwrap();
            let translated = translate(&source);
            if let Err(e) = lua.load(&translated).into_function() {
                failures.push(format!("{}: {e}", f.display()));
                continue;
            }
            if own {
                assert_eq!(hash_comment::rewrite(&source), source, "{}: `#` is a comment in game Lua (table.getn)", f.display());
                assert_eq!(
                    translated.matches("__bit_xor").count(),
                    source.matches("__bit_xor").count(),
                    "{}: `^` is XOR in game Lua (math.pow)",
                    f.display()
                );
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "scans every FAF Lua file; run explicitly"]
fn actual_fa_files_translate_preserves_parseability() {
    // full_moon is recursive-descent; deeply-nested generated files need a big stack.
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

fn run() {
    let Some(root) = crate::test_data::require_fa_dir("actual_fa_files") else {
        return;
    };

    let mut files = Vec::new();
    lua_files(&root, &mut files);
    files.sort();
    assert!(!files.is_empty(), "no .lua files found");

    let version = LuaVersion::lua53().with_luau();
    let parses = |src: &str| full_moon::parse_fallible(src, version).errors().is_empty();

    let mut regressions: Vec<(PathBuf, String)> = Vec::new();
    let mut rewritten = 0usize;
    let mut skipped_unparseable = 0usize;

    for f in &files {
        let Ok(raw) = std::fs::read_to_string(f) else { continue };

        // Input to the bitwise pass: everything in translate() except bitwise.
        let pre = prealloc::strip(&neq::rewrite(&hash_comment::rewrite(strip_bom(&raw))));
        if !parses(&pre) {
            skipped_unparseable += 1;
            continue;
        }

        let out = translate(&raw);
        if out != raw {
            rewritten += 1;
        }
        let result = full_moon::parse_fallible(&out, version);
        if !result.errors().is_empty() {
            regressions.push((
                f.clone(),
                result.errors().first().map(|e| e.to_string()).unwrap_or_default(),
            ));
        }
    }

    println!(
        "\n=== actual fa files: {} files, {} rewritten, {} skipped (already unparseable), {} regressions ===",
        files.len(),
        rewritten,
        skipped_unparseable,
        regressions.len()
    );
    for (f, err) in regressions.iter().take(40) {
        let rel = f.strip_prefix(&root).unwrap_or(f);
        println!("REGRESSION {}: {}", rel.display(), err);
    }

    assert!(
        regressions.is_empty(),
        "{} files: bitwise pass turned parseable input into unparseable output",
        regressions.len()
    );
}

/// The for-in pass's token scan must wrap exactly what the full parse does:
/// byte-identical output over every script FAF and the base game ship (each
/// as the pass sees it, after the passes before it).
#[test]
#[ignore = "scans every FAF and base-game Lua file; run explicitly"]
fn forin_token_scan_matches_full_parse() {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            use super::{bitwise, forin, vararg};
            use crate::engine::vfs::{MountPoint, Vfs};
            let Some(game) = crate::test_data::require_game_dir("forin_token_scan_matches_full_parse") else {
                return;
            };
            let Some(fa_root) = crate::test_data::require_fa_dir("forin_token_scan_matches_full_parse") else {
                return;
            };
            // Each archive at its own mount point, so none hides another's files.
            let mut mounts = vec![
                MountPoint { source: fa_root, mountpoint: "/fa/".into() },
                MountPoint { source: game.join("maps"), mountpoint: "/maps/".into() },
                MountPoint { source: game.join("bin"), mountpoint: "/bin/".into() },
            ];
            for entry in std::fs::read_dir(game.join("gamedata")).expect("read gamedata").flatten() {
                let source = entry.path();
                if source.extension().is_some_and(|e| e.eq_ignore_ascii_case("scd")) {
                    mounts.push(MountPoint { mountpoint: format!("/{}/", entry.file_name().display()), source });
                }
            }
            let vfs = Vfs::new(mounts, vec![]).expect("vfs");
            let mut files: Vec<&str> = vfs.paths_by_patterns(&["**/*.lua"]).expect("pattern").collect();
            files.sort_unstable();
            let (mut wrapped, mut fallback, mut unparseable, mut mismatches) = (0, 0, 0, Vec::new());
            let version = LuaVersion::lua53().with_luau();
            for &f in &files {
                let raw = vfs.read(f).unwrap_or_else(|e| panic!("{f}: {e}"));
                let raw = String::from_utf8_lossy(&raw);
                let pre = vararg::rewrite(&bitwise::rewrite(&prealloc::strip(&neq::rewrite(&hash_comment::rewrite(strip_bom(&raw))))));
                // No reference for a file the full parse rejects (it leaves
                // it unchanged; it can't compile either way).
                if !full_moon::parse_fallible(&pre, version).errors().is_empty() {
                    unparseable += 1;
                    continue;
                }
                let reference = forin::rewrite_ast(&pre);
                match forin::token_spans(&pre) {
                    None => fallback += 1,
                    Some(spans) => {
                        if forin::splice(&pre, spans) != reference {
                            mismatches.push(f);
                        }
                    }
                }
                if reference != pre {
                    wrapped += 1;
                }
            }
            println!(
                "\n=== for-in: {} files, {} rewritten, {} left to the full parse, {} unparseable (skipped), {} mismatches ===",
                files.len(),
                wrapped,
                fallback,
                unparseable,
                mismatches.len()
            );
            for f in mismatches.iter().take(20) {
                println!("MISMATCH {f}");
            }
            assert!(mismatches.is_empty());
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The translation keeps every line where it was: the Lua debugger maps a
/// chunk's lines straight back to the file's (`engine::lua::debugger`), as
/// do error messages and tracebacks.
#[test]
#[ignore = "scans every FAF Lua file; run explicitly"]
fn actual_fa_files_translate_preserves_line_numbers() {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let Some(root) = crate::test_data::require_fa_dir("actual_fa_files_translate_preserves_line_numbers") else {
                return;
            };
            let mut files = Vec::new();
            lua_files(&root, &mut files);
            files.sort();
            let mut moved = Vec::new();
            for f in &files {
                let Ok(raw) = std::fs::read_to_string(f) else { continue };
                if raw.matches('\n').count() != translate(&raw).matches('\n').count() {
                    moved.push(f.clone());
                }
            }
            println!("\n=== lines: {} files, {} with lines moved ===", files.len(), moved.len());
            for f in moved.iter().take(20) {
                println!("MOVED {}", f.display());
            }
            assert!(moved.is_empty());
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Where FAF uses `ipairs` as a value, which the ipairs pass points at the
/// slower Lua 5.0 shim: it should be nowhere in the sim's hot paths, and no
/// file should lose a direct `ipairs(t)` call.
#[test]
#[ignore = "scans every FAF Lua file; run explicitly"]
fn ipairs_value_uses_in_fa() {
    let Some(root) = crate::test_data::require_fa_dir("ipairs_value_uses_in_fa") else {
        return;
    };
    let mut files = Vec::new();
    lua_files(&root, &mut files);
    files.sort();
    assert!(!files.is_empty(), "no .lua files found");
    let mut sites = 0;
    for f in &files {
        let Ok(raw) = std::fs::read_to_string(f) else { continue };
        let out = super::ipairs50::rewrite(&raw);
        let n = out.matches("__ipairs50").count() - raw.matches("__ipairs50").count();
        if n > 0 {
            println!("{}: {n}", f.strip_prefix(&root).unwrap_or(f).display());
            sites += n;
        }
        assert_eq!(out.matches("ipairs(").count(), raw.matches("ipairs(").count(), "{}", f.display());
    }
    println!("=== ipairs value uses rewritten in FAF: {sites} ===");
}
