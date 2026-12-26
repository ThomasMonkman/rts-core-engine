//! The decompiler against chunks built by Lua 5.0.3's `luac`, patched for
//! moho's layout (header, `float` numbers, opcode numbering): the
//! `testdata/*.luac` files, each beside its source. The decompiled source,
//! translated, must behave as the source translated directly, both through
//! the structured path and with every function forced into the dispatch-loop
//! fallback.

use super::*;
use crate::engine::lua_translation::translate;

const GOLDEN: &[(&str, &str, &[u8])] = &[
    ("control", include_str!("testdata/control.lua"), include_bytes!("testdata/control.luac")),
    ("values", include_str!("testdata/values.lua"), include_bytes!("testdata/values.luac")),
];

/// Runs translated `source` and returns its `run()`'s result.
fn run(source: &str) -> String {
    let lua = mlua::Lua::new();
    // The translation's helpers (`__forin`, `__bit_*`), as the engine's shims define them.
    lua.load(include_str!("../../lua/shims/lua50_aliases.lua")).exec().unwrap();
    lua.load(translate(source)).exec().unwrap_or_else(|e| panic!("{e}\n{source}"));
    lua.globals().get::<mlua::Function>("run").unwrap().call::<String>(()).unwrap_or_else(|e| panic!("{e}\n{source}"))
}

fn parses(source: &str) {
    let t = translate(source);
    let r = full_moon::parse_fallible(&t, full_moon::LuaVersion::lua53().with_luau());
    assert!(r.errors().is_empty(), "{:?}\n{t}", r.errors().first());
}

#[test]
fn golden_chunks_decompile_to_source_that_behaves_the_same() {
    for (name, source, chunk) in GOLDEN {
        let expected = run(source);
        let d = decompile(chunk).unwrap();
        assert!(d.warnings.is_empty(), "{name}: {:?}", d.warnings);
        parses(&d.source);
        assert_eq!(run(&d.source), expected, "{name}:\n{}", d.source);
    }
}

#[test]
fn dispatch_fallback_behaves_the_same() {
    for (name, source, chunk) in GOLDEN {
        let expected = run(source);
        structure::FORCE_DISPATCH.set(true);
        let d = decompile(chunk);
        structure::FORCE_DISPATCH.set(false);
        let d = d.unwrap();
        assert!(!d.warnings.is_empty());
        parses(&d.source);
        assert_eq!(run(&d.source), expected, "{name}:\n{}", d.source);
    }
}

/// Statements land on their source lines, so errors point at them.
#[test]
fn statements_keep_their_lines() {
    let d = decompile(GOLDEN[0].2).unwrap();
    for (i, line) in GOLDEN[0].1.lines().enumerate() {
        let line = line.trim();
        if line.starts_with("return \"") || line.starts_with("log(\"") {
            assert!(d.source.lines().nth(i).is_some_and(|l| l.contains(line)), "line {}: {line}\n{}", i + 1, d.source);
        }
    }
}

#[test]
fn constants_print_back_to_the_same_value() {
    for n in [0.1f32, 1.0 / 3.0, 1e10, -2.5, 16777217.0, f32::MIN_POSITIVE, 3.4028235e38] {
        let mut s = String::new();
        ast::number(n, &mut s);
        assert_eq!(s.parse::<f32>().unwrap(), n, "{s}");
    }
    let mut s = String::new();
    ast::quote(b"a\"b\\c\n\0\x01\xff9", &mut s);
    assert_eq!(s, r#""a\"b\\c\n\000\001\2559""#);
    let lua = mlua::Lua::new();
    let v: mlua::String = lua.load(format!("return {s}")).eval().unwrap();
    assert_eq!(&v.as_bytes()[..], b"a\"b\\c\n\0\x01\xff9");
}

/// Moho's bitwise operators print in parentheses, for the bitwise pass.
#[test]
fn bitwise_operators_translate() {
    use ast::{BinOp, Expr, Printer, Stmt, StmtKind};
    let n = |v: f32| Box::new(Expr::Num(v));
    let e = Expr::Bin(BinOp::BOr, Box::new(Expr::Bin(BinOp::BShl, n(1.0), n(4.0))), Box::new(Expr::Bin(BinOp::BAnd, n(7.0), n(2.0))));
    let mut p = Printer::new();
    p.block(&[Stmt { line: 1, kind: StmtKind::Return(vec![e]) }]);
    let lua = mlua::Lua::new();
    lua.load(include_str!("../../lua/shims/lua50_aliases.lua")).exec().unwrap();
    let v: i64 = lua.load(translate(&p.out)).eval().unwrap();
    assert_eq!(v, (1 << 4) | (7 & 2));
}

/// The decompiler's output (precompiled mods) goes through the ipairs pass:
/// `ipairs` as a loop's generator steps like Lua 5.0.
#[test]
fn decompiled_source_is_rewritten() {
    use ast::{Expr, Printer, Stmt, StmtKind};
    let mut p = Printer::new();
    let body = vec![Stmt { line: 2, kind: StmtKind::Raw("n = n + v".into()) }];
    p.block(&[
        Stmt { line: 1, kind: StmtKind::Local(vec!["n".into()], vec![Expr::Num(0.0)]) },
        Stmt { line: 2, kind: StmtKind::GenFor(vec!["_".into(), "v".into()], vec![Expr::Global(b"ipairs".to_vec()), Expr::Raw("{ 1, 2, 3 }".into())], body) },
        Stmt { line: 3, kind: StmtKind::Return(vec![Expr::Raw("tostring(n)".into())]) },
    ]);
    assert!(p.out.contains("ipairs, "), "{}", p.out);
    let lua = mlua::Lua::new();
    lua.load(include_str!("../../lua/shims/lua50_aliases.lua")).exec().unwrap();
    let n: String = lua.load(translate(&p.out)).eval().unwrap();
    assert_eq!(n, "6");
}

#[test]
fn bad_chunks_are_errors() {
    assert!(decompile(b"\x1bLua\x50\x01\x04\x04\x04\x06\x08\x09\x09\x08").is_err());
    let mut chunk = undump::HEADER.to_vec();
    chunk.extend_from_slice(&[0xff; 8]);
    assert!(decompile(&chunk).is_err());
}

/// Every chunk under `LUA50_SAMPLES` (a folder of mods that ship them, such
/// as ReUI's releases) decompiles without the fallback, and compiles.
#[test]
fn sample_chunks_decompile() {
    let Ok(dir) = std::env::var("LUA50_SAMPLES") else { return };
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "lua") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(std::path::Path::new(&dir), &mut files);
    files.sort();
    let lua = mlua::Lua::new();
    let mut n = 0;
    for f in files {
        let bytes = std::fs::read(&f).unwrap();
        if !is_chunk(&bytes) {
            continue;
        }
        n += 1;
        let d = decompile(&bytes).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert!(d.warnings.is_empty(), "{}: {:?}", f.display(), d.warnings);
        parses(&d.source);
        lua.load(translate(&d.source)).into_function().unwrap_or_else(|e| panic!("{}: {e}", f.display()));
    }
    eprintln!("{n} chunks decompiled");
}

/// Decompiles the chunks named in `LUA50_DECOMPILE` (a file listing paths)
/// into `LUA50_DECOMPILE_OUT`, with a disassembly beside each: a dev tool
/// for checking the output against a real `luac`.
#[test]
#[ignore]
fn decompile_listed_chunks() {
    let (Ok(list), Ok(out)) = (std::env::var("LUA50_DECOMPILE"), std::env::var("LUA50_DECOMPILE_OUT")) else { return };
    let list = std::fs::read_to_string(list).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let mut fallbacks = 0;
    for (n, path) in list.lines().filter(|l| !l.is_empty()).enumerate() {
        let bytes = std::fs::read(path).unwrap();
        let base = format!("{out}/{n:03}");
        std::fs::write(format!("{base}.dis"), disassemble(&bytes).unwrap_or_else(|e| e)).unwrap();
        match decompile(&bytes) {
            Ok(d) => {
                fallbacks += d.warnings.len();
                for w in &d.warnings {
                    eprintln!("{path}: {w}");
                }
                std::fs::write(format!("{base}.lua"), d.source).unwrap();
            }
            Err(e) => eprintln!("{path}: {e}"),
        }
    }
    eprintln!("{fallbacks} fallback(s)");
}
