//! Runs mods that ship precompiled moho bytecode: decompiles a Lua 5.0 chunk
//! back to Lua source, which then goes through [`super::translate`] like any
//! other script.
//!
//! - [`undump`] reads the chunk (moho's header and sizes: 4-byte `float`
//!   numbers).
//! - [`opcode`] decodes moho's instruction set (5.0's, plus four bitwise
//!   opcodes, which renumbers the rest).
//! - [`structure`] rebuilds each function's statements and expressions from
//!   the compiler's patterns, using the debug info's local names and scopes.
//! - [`dispatch`] is the fallback for a function that doesn't fit those
//!   patterns: a `while` loop that switches on a pc, with a warning.
//! - [`ast`] prints the result, each statement on its source line where it
//!   can be, so errors point near the right line.
//!
//! The output is Lua 5.0 (moho's dialect), not pretty, but it compiles back
//! to the same bytecode, line info aside, for every function the structured
//! path handles. It's built only at load (deterministic: no hashing, no
//! floating-point maths beyond printing constants).

mod ast;
mod dispatch;
mod opcode;
mod structure;
mod undump;

#[cfg(test)]
mod tests;

/// The source of the chunk `bytes`, and a warning per function that needed
/// the dispatch-loop fallback (or couldn't be lowered at all).
pub struct Decompiled {
    pub source: String,
    pub warnings: Vec<String>,
}

/// Decompiles a moho Lua 5.0 chunk to source.
pub fn decompile(bytes: &[u8]) -> Result<Decompiled, String> {
    let main = undump::undump(bytes)?;
    let mut warnings = Vec::new();
    let f = structure::function(&main, Vec::new(), &mut warnings);
    let mut p = ast::Printer::new();
    p.block(&f.body);
    let mut source = p.out;
    source.push('\n');
    Ok(Decompiled { source, warnings })
}

/// `s` as a Lua string literal.
pub fn quote_str(s: &str, out: &mut String) {
    ast::quote(s.as_bytes(), out);
}

/// Whether `bytes` is a precompiled chunk (any Lua version).
pub fn is_chunk(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x1bLua")
}

/// The disassembly of a chunk, for debugging: one line per instruction,
/// nested functions after their parent.
#[allow(dead_code)]
pub fn disassemble(bytes: &[u8]) -> Result<String, String> {
    fn one(p: &undump::Proto, path: &str, out: &mut String) {
        use std::fmt::Write;
        let _ = writeln!(out, "function {path} (line {}, {} params{}, {} upvalues, stack {})", p.line_defined, p.numparams, if p.is_vararg { ", vararg" } else { "" }, p.nups, p.maxstacksize);
        for (i, v) in p.locvars.iter().enumerate() {
            let _ = writeln!(out, "  local {i} {} {}..{}", String::from_utf8_lossy(&v.name), v.startpc, v.endpc);
        }
        for (i, k) in p.constants.iter().enumerate() {
            let _ = writeln!(out, "  k{i} = {k:?}");
        }
        for (pc, &w) in p.code.iter().enumerate() {
            match opcode::Instr::decode(w) {
                Some(i) => {
                    let _ = writeln!(out, "  [{pc}] {:>4} {i}", p.line(pc).unwrap_or(0));
                }
                None => {
                    let _ = writeln!(out, "  [{pc}] ?? {w:08x}");
                }
            }
        }
        for (i, c) in p.protos.iter().enumerate() {
            one(c, &format!("{path}.{i}"), out);
        }
    }
    let main = undump::undump(bytes)?;
    let mut out = String::new();
    one(&main, "main", &mut out);
    Ok(out)
}
