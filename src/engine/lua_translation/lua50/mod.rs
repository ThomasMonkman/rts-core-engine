//! Moho's precompiled Lua 5.0 chunks: reading them ([`undump`]) and their
//! instruction set ([`opcode`]).

// Read by the decompiler, which comes next.
#![allow(dead_code)]

mod opcode;
mod undump;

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
