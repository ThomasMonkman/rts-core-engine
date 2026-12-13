//! The fallback for a function the structured decompiler can't handle: its
//! bytecode lowered to a dispatch loop (Luau has no `goto`).
//!
//! ```lua
//! local __pc = 0
//! while true do
//!     if __pc < 7 then ... else ... end   -- a binary search on __pc
//! end
//! ```
//!
//! Registers are locals `__r0`, `__r1`, ... (a table `__R` past 180, Luau's
//! limit being 200 locals). A register a closure captures is a box,
//! `__r3[1]`: the closure keeps the box, and `CLOSE` gives the register a new
//! one, so each closure sees the variable it captured, as in Lua. A call
//! with all its results (`C = 0`) packs them in `__mr` for the instruction
//! after it, which always takes them.

use std::collections::BTreeSet;
use std::fmt::Write;

use super::ast::{Expr, Func, Printer, Stmt, StmtKind, is_name, number, quote};
use super::opcode::{FIELDS_PER_FLUSH, Instr, MAXSTACK, Op};
use super::structure::decode;
use super::undump::{Constant, Proto};

pub fn function(p: &Proto, upvals: Vec<Expr>, reason: &str, warnings: &mut Vec<String>) -> Func {
    let src = p.source.as_deref().map(String::from_utf8_lossy).unwrap_or_default();
    warnings.push(format!("{src}:{}: function lowered to a dispatch loop ({reason})", p.line_defined));
    let params: Vec<String> = (0..p.numparams).map(|i| format!("__a{i}")).collect();
    let body = match lower(p, &upvals, warnings) {
        Ok(text) => text,
        Err(e) => {
            warnings.push(format!("{src}:{}: function can't be lowered either ({e}); it raises an error when called", p.line_defined));
            let mut t = String::from("error(");
            quote(format!("precompiled function at {src}:{} couldn't be decompiled: {e}", p.line_defined).as_bytes(), &mut t);
            t.push_str(", 0)");
            t
        }
    };
    Func { params, vararg: p.is_vararg, body: vec![Stmt { line: 0, kind: StmtKind::Raw(body) }], line: p.line_defined }
}

struct Lower<'a> {
    p: &'a Proto,
    code: Vec<Instr>,
    upvals: Vec<String>,
    boxed: BTreeSet<u32>,
    table: bool,
    warnings: &'a mut Vec<String>,
}

fn lower(p: &Proto, upvals: &[Expr], warnings: &mut Vec<String>) -> Result<String, String> {
    let code = decode(p)?;
    let n = code.len();
    let mut boxed = BTreeSet::new();
    for (pc, i) in code.iter().enumerate() {
        if i.op == Op::Closure {
            let child = p.protos.get(i.bx() as usize).ok_or("closure index out of range")?;
            for u in 0..child.nups as usize {
                match code.get(pc + 1 + u) {
                    Some(m) if m.op == Op::Move => {
                        boxed.insert(m.b);
                    }
                    Some(m) if m.op == Op::GetUpval => {}
                    _ => return Err("bad closure pseudo-instruction".into()),
                }
            }
        }
    }
    let upvals = upvals
        .iter()
        .map(|e| {
            let mut pr = Printer::compact();
            pr.block(&[Stmt { line: 0, kind: StmtKind::Return(vec![e.clone()]) }]);
            pr.out.trim_start_matches("return ").to_string()
        })
        .collect();
    let nregs = (p.maxstacksize as u32).max(p.numparams as u32 + 1) + 1;
    let mut l = Lower { p, code, upvals, boxed, table: nregs > 180, warnings };

    // Leaders: the starts of basic blocks.
    let mut leaders = BTreeSet::from([0usize]);
    let mut pc = 0;
    while pc < n {
        let i = l.code[pc];
        let skip = if i.op == Op::Closure { p.protos[i.bx() as usize].nups as usize } else { 0 };
        let next = pc + 1 + skip;
        match i.op {
            Op::Jmp | Op::ForLoop | Op::TForPrep => {
                leaders.insert(l.jump(pc));
                leaders.insert(next);
            }
            Op::Eq | Op::Lt | Op::Le | Op::Test | Op::LoadBool | Op::TForLoop | Op::Return | Op::TailCall => {
                leaders.insert(pc + 1);
                leaders.insert(pc + 2);
            }
            _ => {}
        }
        pc = next;
    }
    leaders.retain(|&x| x < n);
    // A closure's pseudo-instructions aren't block starts.
    for (pc, i) in l.code.iter().enumerate() {
        if i.op == Op::Closure {
            for u in 1..=p.protos[i.bx() as usize].nups as usize {
                leaders.remove(&(pc + u));
            }
        }
    }
    let leaders: Vec<usize> = leaders.into_iter().collect();

    let mut blocks = Vec::new();
    for (k, &start) in leaders.iter().enumerate() {
        let end = leaders.get(k + 1).copied().unwrap_or(n);
        blocks.push((start, l.block(start, end)?));
    }

    let mut out = String::new();
    if l.table {
        out.push_str("local __R = {}\n");
    } else {
        let regs: Vec<String> = (0..nregs).map(|r| format!("__r{r}")).collect();
        let _ = writeln!(out, "local {}", regs.join(", "));
    }
    for &r in &l.boxed {
        let _ = writeln!(out, "{} = {{}}", l.reg_var(r));
    }
    for i in 0..p.numparams as u32 {
        let _ = writeln!(out, "{} = __a{i}", l.r(i));
    }
    if p.is_vararg {
        let _ = writeln!(out, "{} = {{n = select(\"#\", ...), ...}}", l.r(p.numparams as u32));
    }
    out.push_str("local __pc, __mr = 0, nil\nwhile true do\n");
    tree(&blocks, &mut out);
    out.push_str("end");
    Ok(out)
}

/// A binary search over the blocks by start pc.
fn tree(blocks: &[(usize, String)], out: &mut String) {
    if blocks.len() == 1 {
        out.push_str(&blocks[0].1);
        return;
    }
    let mid = blocks.len() / 2;
    let _ = writeln!(out, "if __pc < {} then", blocks[mid].0);
    tree(&blocks[..mid], out);
    out.push_str("else\n");
    tree(&blocks[mid..], out);
    out.push_str("end\n");
}

impl Lower<'_> {
    fn jump(&self, pc: usize) -> usize {
        (pc as i64 + 1 + self.code[pc].sbx() as i64) as usize
    }

    /// The variable holding register `r` (the box itself, if boxed).
    fn reg_var(&self, r: u32) -> String {
        if self.table { format!("__R[{r}]") } else { format!("__r{r}") }
    }

    /// Register `r`'s value as an expression / assignment target.
    fn r(&self, r: u32) -> String {
        if self.boxed.contains(&r) { format!("{}[1]", self.reg_var(r)) } else { self.reg_var(r) }
    }

    fn k(&self, i: u32) -> Result<String, String> {
        let mut s = String::new();
        match self.p.constants.get(i as usize) {
            Some(Constant::Nil) => s.push_str("nil"),
            Some(Constant::Number(n)) => {
                s.push('(');
                number(*n, &mut s);
                s.push(')');
            }
            Some(Constant::String(v)) => quote(v, &mut s),
            None => return Err(format!("constant {i} out of range")),
        }
        Ok(s)
    }

    fn rk(&self, x: u32) -> Result<String, String> {
        if x >= MAXSTACK { self.k(x - MAXSTACK) } else { Ok(self.r(x)) }
    }

    fn global(&self, i: u32) -> Result<String, String> {
        match self.p.constants.get(i as usize) {
            Some(Constant::String(s)) if is_name(s) => Ok(String::from_utf8(s.clone()).unwrap()),
            Some(Constant::String(s)) => {
                let mut t = String::from("getfenv(1)[");
                quote(s, &mut t);
                t.push(']');
                Ok(t)
            }
            _ => Err("global name isn't a string".into()),
        }
    }

    fn upval(&self, i: u32) -> Result<String, String> {
        self.upvals.get(i as usize).cloned().ok_or_else(|| format!("upvalue {i} out of range"))
    }

    /// Registers `from..to` as a list, plus the previous instruction's open
    /// results when `open`.
    fn list(&self, pc: usize, from: u32, to: Option<u32>) -> Result<String, String> {
        let (to, open) = match to {
            Some(t) => (t, false),
            None => {
                let prev = pc.checked_sub(1).map(|p| self.code[p]).ok_or("open list at the start")?;
                if prev.op != Op::Call || prev.c != 0 {
                    return Err(format!("open list at {pc} not after an open call"));
                }
                (prev.a, true)
            }
        };
        let mut items: Vec<String> = (from..to).map(|r| self.r(r)).collect();
        if open {
            items.push("table.unpack(__mr, 1, __mr.n)".into());
        }
        Ok(items.join(", "))
    }

    fn block(&mut self, start: usize, end: usize) -> Result<String, String> {
        let mut out = String::new();
        let mut pc = start;
        while pc < end {
            let i = self.code[pc];
            let a = i.a;
            let next = pc + 1;
            macro_rules! line {
                ($($t:tt)*) => {{ let _ = writeln!(out, $($t)*); }};
            }
            match i.op {
                Op::Move => line!("{} = {}", self.r(a), self.r(i.b)),
                Op::LoadK => line!("{} = {}", self.r(a), self.k(i.bx())?),
                Op::LoadBool => {
                    line!("{} = {}", self.r(a), if i.b != 0 { "true" } else { "false" });
                    if i.c != 0 {
                        line!("__pc = {}", pc + 2);
                        return Ok(out);
                    }
                }
                Op::LoadNil => {
                    for r in a..=i.b {
                        line!("{} = nil", self.r(r));
                    }
                }
                Op::GetUpval => line!("{} = {}", self.r(a), self.upval(i.b)?),
                Op::GetGlobal => line!("{} = {}", self.r(a), self.global(i.bx())?),
                Op::GetTable => line!("{} = {}[{}]", self.r(a), self.r(i.b), self.rk(i.c)?),
                Op::SetGlobal => line!("{} = {}", self.global(i.bx())?, self.r(a)),
                Op::SetUpval => line!("{} = {}", self.upval(i.b)?, self.r(a)),
                Op::SetTable => line!("{}[{}] = {}", self.r(a), self.rk(i.b)?, self.rk(i.c)?),
                Op::NewTable => line!("{} = {{}}", self.r(a)),
                Op::Method => line!("do local __s = {}; {} = __s; {} = __s[{}] end", self.r(i.b), self.r(a + 1), self.r(a), self.rk(i.c)?),
                Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Pow | Op::BAnd | Op::BOr | Op::BShl | Op::BShr => {
                    let sym = match i.op {
                        Op::Add => "+",
                        Op::Sub => "-",
                        Op::Mul => "*",
                        Op::Div => "/",
                        Op::Pow => "^",
                        Op::BAnd => "&",
                        Op::BOr => "|",
                        Op::BShl => "<<",
                        _ => ">>",
                    };
                    line!("{} = ({} {sym} {})", self.r(a), self.rk(i.b)?, self.rk(i.c)?);
                }
                Op::Unm => line!("{} = -{}", self.r(a), self.r(i.b)),
                Op::Not => line!("{} = not {}", self.r(a), self.r(i.b)),
                Op::Concat => {
                    let parts: Vec<String> = (i.b..=i.c).map(|r| self.r(r)).collect();
                    line!("{} = {}", self.r(a), parts.join(" .. "));
                }
                Op::Jmp => {
                    line!("__pc = {}", self.jump(pc));
                    return Ok(out);
                }
                Op::Eq | Op::Lt | Op::Le => {
                    let sym = match i.op {
                        Op::Eq => "==",
                        Op::Lt => "<",
                        _ => "<=",
                    };
                    // Skip the JMP after it unless the comparison is `A`.
                    line!("if ({} {sym} {}) == {} then __pc = {} else __pc = {} end", self.rk(i.b)?, self.rk(i.c)?, i.a != 0, pc + 1, pc + 2);
                    return Ok(out);
                }
                Op::Test => {
                    let truth = if i.c != 0 { self.r(i.b) } else { format!("not {}", self.r(i.b)) };
                    line!("if {truth} then {} = {}; __pc = {} else __pc = {} end", self.r(a), self.r(i.b), pc + 1, pc + 2);
                    return Ok(out);
                }
                Op::Call | Op::TailCall => {
                    let args = self.list(pc, a + 1, (i.b != 0).then(|| a + i.b))?;
                    let call = format!("{}({args})", self.r(a));
                    if i.op == Op::TailCall {
                        line!("do return {call} end");
                        return Ok(out);
                    }
                    match i.c {
                        0 => line!("__mr = table.pack({call})"),
                        1 => line!("{call}"),
                        c => {
                            let regs: Vec<String> = (a..a + c - 1).map(|r| self.r(r)).collect();
                            line!("{} = {call}", regs.join(", "));
                        }
                    }
                }
                Op::Return if pc > 0 && self.code[pc - 1].op == Op::TailCall => {
                    // Never reached: the tail call returned.
                    line!("do return end");
                    return Ok(out);
                }
                Op::Return => {
                    let vals = self.list(pc, a, (i.b != 0).then(|| a + i.b - 1))?;
                    line!("do return {vals} end");
                    return Ok(out);
                }
                Op::ForLoop => {
                    let (x, lim, step) = (self.r(a), self.r(a + 1), self.r(a + 2));
                    line!("do local __i = {x} + {step}; if ({step} > 0 and __i <= {lim}) or ({step} <= 0 and __i >= {lim}) then {x} = __i; __pc = {} else __pc = {} end end", self.jump(pc), next);
                    return Ok(out);
                }
                Op::TForLoop => {
                    let results: Vec<String> = (a + 2..=a + 2 + i.c).map(|r| self.r(r)).collect();
                    line!("{} = {}({}, {})", results.join(", "), self.r(a), self.r(a + 1), self.r(a + 2));
                    line!("if {} == nil then __pc = {} else __pc = {} end", self.r(a + 2), pc + 2, pc + 1);
                    return Ok(out);
                }
                Op::TForPrep => {
                    line!("if type({0}) == \"table\" then {1} = {0}; {0} = next end", self.r(a), self.r(a + 1));
                    line!("__pc = {}", self.jump(pc));
                    return Ok(out);
                }
                Op::SetList | Op::SetListO => {
                    let base = i.bx() - i.bx() % FIELDS_PER_FLUSH;
                    let top = if i.op == Op::SetList {
                        a + i.bx() % FIELDS_PER_FLUSH + 2
                    } else {
                        let prev = pc.checked_sub(1).map(|p| self.code[p]).ok_or("open list at the start")?;
                        if prev.op != Op::Call || prev.c != 0 {
                            return Err("SETLISTO not after an open call".into());
                        }
                        prev.a
                    };
                    for r in a + 1..top {
                        line!("{}[{}] = {}", self.r(a), base + r - a, self.r(r));
                    }
                    if i.op == Op::SetListO {
                        line!("for __i = 1, __mr.n do {}[{} + __i] = __mr[__i] end", self.r(a), base + top - a - 1);
                    }
                }
                Op::Close => {
                    for &r in self.boxed.range(a..) {
                        line!("{0} = {{{0}[1]}}", self.reg_var(r));
                    }
                }
                Op::Closure => {
                    let child = &self.p.protos[i.bx() as usize];
                    let mut ups = Vec::new();
                    let mut caps = String::new();
                    for u in 0..child.nups as usize {
                        let ps = self.code[pc + 1 + u];
                        if ps.op == Op::Move {
                            let _ = write!(caps, "local __c{u} = {}; ", self.reg_var(ps.b));
                            ups.push(Expr::Raw(format!("__c{u}[1]")));
                        } else {
                            ups.push(Expr::Raw(self.upval(ps.b)?));
                        }
                    }
                    let f = super::structure::function(child, ups, self.warnings);
                    let mut pr = Printer::compact();
                    pr.block(&[Stmt { line: 0, kind: StmtKind::Return(vec![Expr::Function(Box::new(f))]) }]);
                    let text = pr.out.trim_start_matches("return ").to_string();
                    line!("do {caps}{} = {text} end", self.r(a));
                    pc += 1 + child.nups as usize;
                    continue;
                }
            }
            pc = next;
        }
        let _ = writeln!(out, "__pc = {end}");
        Ok(out)
    }
}
