//! The structured decompiler: one function's bytecode back to statements.
//!
//! It reads the code the way Lua 5.0's compiler wrote it. Locals come from
//! the debug info: the locals live at a pc hold registers `0..n` in the order
//! they were declared, and every register above them is a temporary. An
//! instruction writing a temporary leaves an expression pending in it; the
//! instruction that reads it takes the expression, so expressions rebuild as
//! trees. Writes to locals, globals, fields and upvalues are statements.
//!
//! Control flow is matched against the compiler's patterns:
//! - a conditional jump (`EQ` / `LT` / `LE` / `TEST`, then `JMP`) is an
//!   *atom*. The atoms of one condition are reduced pairwise into `and` /
//!   `or` trees by where they jump ([`reduce`]). Atoms that jump to a
//!   `LOADBOOL` pair, or `TEST`s that copy a value, are an `and` / `or`
//!   *value* that ends in a register.
//! - `if`: the longest run of atoms that reduces to one condition, its false
//!   target ending the `then` block; a `JMP` forward at the end of that block
//!   skips an `else`.
//! - `while`: a `JMP` forward to a condition at the loop's end that jumps
//!   back to the body. `repeat`: a jump back to a statement's start.
//!   `for`: `SUB`, `JMP` to a `FORLOOP`; `TFORPREP` to a `TFORLOOP`.
//! - `break` / `continue`: a `JMP` to the loop's exit / next iteration.
//!
//! Anything that doesn't match fails the function with an error, and the
//! caller lowers that function to a dispatch loop instead
//! ([`super::dispatch`]).

use super::ast::{BinOp, Call, CmpOp, Expr, Func, Stmt, StmtKind, TableItem};
use super::opcode::{FIELDS_PER_FLUSH, Instr, MAXSTACK, Op};
use super::undump::{Constant, Proto};

pub type Result<T> = std::result::Result<T, String>;

#[cfg(test)]
thread_local! {
    /// Lowers every function to a dispatch loop, to test the fallback.
    pub static FORCE_DISPATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

macro_rules! bail {
    ($($t:tt)*) => { return Err(format!($($t)*)) };
}

/// A register's pending value.
#[derive(Clone, Debug)]
enum Slot {
    Empty,
    Val(Expr),
    /// Result `idx` of the call `st.multis[id]` (a call with several results).
    Multi(usize, usize),
    /// Every result of a call (`C = 0`), up to the top of the stack.
    Open(Expr),
    /// `SELF`: the method, and the object in the register above.
    Method(Expr, Vec<u8>),
    SelfArg,
    /// A table being built: its items so far, the next array register not
    /// yet taken into them, whether it ended in an open call, and its
    /// `NEWTABLE`'s hash size.
    Table(Vec<TableItem>, u32, bool, u32),
}

/// A value being stored: an expression, or one result of a multiple-result
/// call (`a, b = f()`).
#[derive(Clone, Debug)]
enum Val {
    E(Expr),
    Piece(usize, usize),
}

#[derive(Clone, Debug)]
enum AtomKind {
    /// Jumps when the expression is true.
    Cond(Expr),
    /// `TEST R X C`: jumps with `X` as the value when `X`'s truth is `pol`.
    /// `ambiguous`: `R` is `X`'s own temporary, so it's a plain test in a
    /// condition, a value only if it ends an `and` / `or` value.
    Val(Expr, bool, u32, bool),
}

#[derive(Clone, Debug)]
struct Atom {
    kind: AtomKind,
    target: usize,
    /// The pc after its `JMP`.
    end: usize,
    /// The pc of its comparison / test.
    at: usize,
    /// The state just after it, to go back to when the condition is found
    /// to end here.
    snapshot: Option<Box<State>>,
}

#[derive(Clone, Debug, Default)]
struct State {
    regs: Vec<Slot>,
    multis: Vec<(Expr, usize)>,
    open: Vec<Atom>,
    /// A multiple assignment being collected: (target, value) in store order.
    multi_assign: Vec<(Expr, Val)>,
    /// The pc the current statement started at, for its line.
    stmt_pc: usize,
}

impl State {
    fn new(n: usize, pc: usize) -> State {
        State { regs: vec![Slot::Empty; n + 2], stmt_pc: pc, ..Default::default() }
    }

    fn reg(&mut self, r: u32) -> &mut Slot {
        let r = r as usize;
        if r >= self.regs.len() {
            self.regs.resize(r + 1, Slot::Empty);
        }
        &mut self.regs[r]
    }

    fn any_pending(&self, from: u32) -> bool {
        self.regs.iter().skip(from as usize).any(|s| !matches!(s, Slot::Empty))
    }
}

#[derive(Clone, Copy, Default)]
struct Loop {
    brk: Option<usize>,
    cont: Option<usize>,
    /// A `repeat`'s head and the pc of the jump back to it.
    until: Option<(usize, usize)>,
}

/// What stopped a straight run of instructions.
enum Flow {
    Next(usize),
    /// A statement can't start while a condition's atoms are open: end the
    /// condition first (it's an `if`).
    Resolve,
}

pub struct FnCx<'a> {
    p: &'a Proto,
    code: Vec<Instr>,
    upvals: Vec<Expr>,
    reg: Vec<u32>,
    declared: Vec<bool>,
    pub warnings: &'a mut Vec<String>,
}

/// Decompiles `p`, whose upvalues read as `upvals`, to a function: structured
/// if it can be, else as a dispatch loop (with a warning).
pub fn function(p: &Proto, upvals: Vec<Expr>, warnings: &mut Vec<String>) -> Func {
    #[cfg(test)]
    if FORCE_DISPATCH.get() {
        return super::dispatch::function(p, upvals, "forced by a test", warnings);
    }
    let before = warnings.len();
    let structured = {
        let mut cx = match FnCx::new(p, upvals.clone(), warnings) {
            Ok(cx) => cx,
            Err(e) => return super::dispatch::function(p, upvals, &e, warnings),
        };
        cx.run()
    };
    match structured {
        Ok(f) => f,
        Err(e) => {
            // The nested functions are decompiled again inside the fallback.
            warnings.truncate(before);
            super::dispatch::function(p, upvals, &e, warnings)
        }
    }
}

/// `p`'s instructions.
pub fn decode(p: &Proto) -> Result<Vec<Instr>> {
    p.code.iter().map(|&w| Instr::decode(w).ok_or_else(|| format!("unknown opcode {}", w & 0x3f))).collect()
}

impl<'a> FnCx<'a> {
    fn new(p: &'a Proto, upvals: Vec<Expr>, warnings: &'a mut Vec<String>) -> Result<FnCx<'a>> {
        let code = decode(p)?;
        if p.locvars.len() < p.numparams as usize + p.is_vararg as usize && (p.numparams > 0 || p.is_vararg) {
            bail!("no local variable names (stripped debug info)");
        }
        if p.upvalues.len() != p.nups as usize && p.nups > 0 {
            bail!("no upvalue names");
        }
        let lv = &p.locvars;
        let mut reg = Vec::with_capacity(lv.len());
        for (v, l) in lv.iter().enumerate() {
            let n = lv[..v].iter().filter(|u| u.startpc <= l.startpc && (l.startpc < u.endpc || u.startpc == l.startpc)).count();
            reg.push(n as u32);
            if l.endpc < l.startpc || l.endpc > code.len() + 1 {
                bail!("bad local range");
            }
        }
        let mut declared = vec![false; lv.len()];
        // Parameters, and a vararg function's `arg`.
        let fixed = p.numparams as usize + p.is_vararg as usize;
        for d in declared.iter_mut().take(fixed) {
            *d = true;
        }
        Ok(FnCx { p, code, upvals, reg, declared, warnings })
    }

    fn run(&mut self) -> Result<Func> {
        let p = self.p;
        let mut params = Vec::new();
        for v in &p.locvars[..p.numparams as usize] {
            params.push(self.name_of(&v.name)?);
        }
        if p.is_vararg && p.numparams as usize <= p.locvars.len() && !p.locvars.is_empty() && p.locvars.len() > p.numparams as usize {
            let a = &p.locvars[p.numparams as usize];
            if a.name != b"arg" || a.startpc != 0 {
                bail!("vararg function without `arg`");
            }
        }
        let n = self.code.len();
        let end = if matches!(self.code[n - 1], Instr { op: Op::Return, a: 0, b: 1, .. }) { n - 1 } else { bail!("doesn't end in RETURN") };
        let body = self.block(0, end, Loop::default())?;
        Ok(Func { params, vararg: p.is_vararg, body, line: p.line_defined })
    }

    fn name_of(&self, n: &[u8]) -> Result<String> {
        if super::ast::is_name(n) {
            Ok(String::from_utf8(n.to_vec()).unwrap())
        } else {
            bail!("local name `{}` isn't a name", String::from_utf8_lossy(n))
        }
    }

    fn line(&self, pc: usize) -> u32 {
        self.p.line(pc.min(self.code.len() - 1)).unwrap_or(0)
    }

    fn active(&self, pc: usize) -> usize {
        self.p.locvars.iter().filter(|v| v.startpc <= pc && pc < v.endpc).count()
    }

    fn local_name(&self, r: u32, pc: usize) -> Result<String> {
        for (v, l) in self.p.locvars.iter().enumerate().rev() {
            if self.reg[v] == r && l.startpc <= pc && pc < l.endpc {
                return self.name_of(&l.name);
            }
        }
        bail!("no local in register {r} at {pc}")
    }

    fn k(&self, i: u32) -> Result<Expr> {
        Ok(match self.p.constants.get(i as usize) {
            Some(Constant::Nil) => Expr::Nil,
            Some(Constant::Number(n)) => Expr::Num(*n),
            Some(Constant::String(s)) => Expr::Str(s.clone()),
            None => bail!("constant {i} out of range"),
        })
    }

    fn kstr(&self, i: u32) -> Result<Vec<u8>> {
        match self.p.constants.get(i as usize) {
            Some(Constant::String(s)) => Ok(s.clone()),
            _ => bail!("constant {i} isn't a string"),
        }
    }

    fn is_local(&self, r: u32, pc: usize) -> bool {
        (r as usize) < self.active(pc)
    }

    /// Reads register `r` at `pc`: a local by name, else the pending value.
    fn take(&self, st: &mut State, r: u32, pc: usize) -> Result<Expr> {
        if self.is_local(r, pc) {
            return Ok(Expr::Name(self.local_name(r, pc)?));
        }
        match std::mem::replace(st.reg(r), Slot::Empty) {
            Slot::Val(e) => Ok(e),
            Slot::Table(items, next, open_last, c) => finish_table(items, next, open_last, c, r),
            s => bail!("register {r} read at {pc} holds {s:?}"),
        }
    }

    fn take_val(&self, st: &mut State, r: u32, pc: usize) -> Result<Val> {
        if !self.is_local(r, pc)
            && let Slot::Multi(id, i) = st.reg(r).clone()
        {
            *st.reg(r) = Slot::Empty;
            return Ok(Val::Piece(id, i));
        }
        Ok(Val::E(self.take(st, r, pc)?))
    }

    fn rk(&self, st: &mut State, x: u32, pc: usize) -> Result<Expr> {
        if x >= MAXSTACK { self.k(x - MAXSTACK) } else { self.take(st, x, pc) }
    }

    fn upval(&self, i: u32) -> Result<Expr> {
        self.upvals.get(i as usize).cloned().ok_or_else(|| format!("upvalue {i} out of range"))
    }

    /// The values in registers `from..to`, collapsing a multiple-result
    /// call's results back into the call.
    fn take_list(&self, st: &mut State, from: u32, to: u32, pc: usize) -> Result<Vec<Expr>> {
        let mut out = Vec::new();
        let mut r = from;
        while r < to {
            if !self.is_local(r, pc) {
                match st.reg(r).clone() {
                    Slot::Multi(id, 0) => {
                        let (call, n) = st.multis[id].clone();
                        for i in 0..n {
                            match st.reg(r + i as u32) {
                                Slot::Multi(id2, i2) if *id2 == id && *i2 == i => *st.reg(r + i as u32) = Slot::Empty,
                                _ => bail!("split multiple results"),
                            }
                        }
                        if r + n as u32 > to {
                            bail!("multiple results past the list");
                        }
                        out.push(call);
                        r += n as u32;
                        continue;
                    }
                    Slot::Open(e) => {
                        *st.reg(r) = Slot::Empty;
                        out.push(e);
                        r += 1;
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(self.take(st, r, pc)?);
            r += 1;
        }
        Ok(out)
    }

    /// The registers from `from` up to and including an open call's.
    fn take_open_list(&self, st: &mut State, from: u32, pc: usize) -> Result<Vec<Expr>> {
        let top = (from as usize..st.regs.len()).find(|&r| matches!(st.regs[r], Slot::Open(_))).ok_or("no open call for a B = 0 list")?;
        self.take_list(st, from, top as u32 + 1, pc)
    }

    /// Whether writing local register `r` at `pc` is the last operand of an
    /// `and` / `or` value being built into it.
    fn value_target(&self, st: &State, r: u32, pc: usize) -> bool {
        st.open.iter().any(|a| {
            a.target > pc
                && (matches!(a.kind, AtomKind::Val(_, _, ar, false) if ar == r)
                    || matches!(self.code.get(a.target), Some(Instr { op: Op::LoadBool, a: ar, c: 1, .. }) if *ar == r)
                    || matches!(self.code.get(a.target), Some(Instr { op: Op::LoadBool, a: ar, b: 1, c: 0, .. }) if *ar == r && a.target > 0 && matches!(self.code[a.target - 1], Instr { op: Op::LoadBool, c: 1, .. })))
        })
    }

    /// Whether writing register `r` at `pc` is a statement.
    fn writes_local(&self, st: &State, r: u32, pc: usize) -> bool {
        self.is_local(r, pc) && !self.value_target(st, r, pc)
    }

    /// Writes `v` to register `r`: pending if it's a temporary (or the last
    /// operand of an `and` / `or` value), else an assignment.
    fn write(&mut self, st: &mut State, out: &mut Vec<Stmt>, r: u32, v: Val, pc: usize) -> Result<()> {
        if self.writes_local(st, r, pc) {
            let name = Expr::Name(self.local_name(r, pc)?);
            return self.store(st, out, name, v, pc);
        }
        *st.reg(r) = match v {
            Val::E(e) => Slot::Val(e),
            Val::Piece(id, i) => Slot::Multi(id, i),
        };
        Ok(())
    }

    /// A store to a variable: an assignment statement, or part of a
    /// multiple assignment while other values are still pending.
    fn store(&mut self, st: &mut State, out: &mut Vec<Stmt>, target: Expr, v: Val, pc: usize) -> Result<()> {
        st.multi_assign.push((target, v));
        if st.any_pending(self.active(pc) as u32) {
            return Ok(());
        }
        let mut pairs = std::mem::take(&mut st.multi_assign);
        pairs.reverse();
        let (targets, vals): (Vec<Expr>, Vec<Val>) = pairs.into_iter().unzip();
        let values = collapse(&st.multis, vals)?;
        let kind = StmtKind::Assign(targets, values);
        out.push(Stmt { line: def_line(self.line(st.stmt_pc), &kind), kind });
        st.stmt_pc = pc + 1;
        Ok(())
    }

    fn emit(&self, st: &mut State, out: &mut Vec<Stmt>, kind: StmtKind, pc: usize) {
        out.push(Stmt { line: self.line(st.stmt_pc), kind });
        st.stmt_pc = pc + 1;
    }

    /// Whether the instruction at `pc` starts a statement (so an open
    /// condition must end before it).
    fn is_statement(&self, st: &State, pc: usize) -> bool {
        let i = self.code[pc];
        match i.op {
            Op::SetGlobal | Op::SetUpval | Op::Return | Op::TailCall | Op::Jmp | Op::Close | Op::ForLoop | Op::TForLoop | Op::TForPrep | Op::SetList | Op::SetListO => {
                !matches!(i.op, Op::SetList | Op::SetListO)
            }
            Op::SetTable => !(!self.is_local(i.a, pc) && matches!(st.regs.get(i.a as usize), Some(Slot::Table(..)))),
            Op::Call => i.c == 1 || (i.c >= 2 && (i.a..i.a + i.c - 1).any(|r| self.writes_local(st, r, pc))),
            Op::LoadNil => (i.a..=i.b).any(|r| self.writes_local(st, r, pc)),
            Op::Eq | Op::Lt | Op::Le | Op::Test => false,
            Op::Method => self.writes_local(st, i.a, pc) || self.writes_local(st, i.a + 1, pc),
            Op::Sub if self.is_for_prep(pc) => true,
            _ => self.writes_local(st, i.a, pc),
        }
    }

    /// `SUB A A A+2; JMP` to a `FORLOOP A` that jumps back after the `JMP`.
    fn is_for_prep(&self, pc: usize) -> bool {
        let i = self.code[pc];
        if i.op != Op::Sub || i.b != i.a || i.c != i.a + 2 {
            return false;
        }
        let Some(j) = self.code.get(pc + 1) else { return false };
        if j.op != Op::Jmp {
            return false;
        }
        let t = (pc as i64 + 2 + j.sbx() as i64) as usize;
        matches!(self.code.get(t), Some(f) if f.op == Op::ForLoop && f.a == i.a && t as i64 + 1 + f.sbx() as i64 == pc as i64 + 2)
    }

    fn jmp_target(&self, pc: usize) -> usize {
        (pc as i64 + 1 + self.code[pc].sbx() as i64) as usize
    }

    /// The statements of `start..end`.
    fn block(&mut self, start: usize, end: usize, lp: Loop) -> Result<Vec<Stmt>> {
        let mut out = Vec::new();
        let mut st = State::new(self.p.maxstacksize as usize, start);
        let mut pc = start;
        loop {
            if let Some(next) = self.value_end(&mut st, &mut out, pc)? {
                match next {
                    Flow::Next(n) => {
                        pc = n;
                        continue;
                    }
                    Flow::Resolve => {
                        pc = self.resolve(&mut st, &mut out, end, lp)?;
                        continue;
                    }
                }
            }
            let acts: Vec<usize> = (0..self.p.locvars.len()).filter(|&v| !self.declared[v] && self.p.locvars[v].startpc == pc && (pc < end || self.p.locvars[v].endpc <= end)).collect();
            let stmt_here = !acts.is_empty() || pc >= end || self.is_statement(&st, pc) || self.is_repeat_head(&st, pc, end, lp);
            if stmt_here && !st.open.is_empty() {
                if pc >= end && lp.until.is_some_and(|(_, j)| j + 1 == end) && let Some(cond) = self.until_cond(&mut st, lp)? {
                    // The `until` condition: the caller takes it off the end.
                    out.push(Stmt { line: self.line(st.stmt_pc), kind: StmtKind::Repeat(Vec::new(), cond) });
                    return Ok(out);
                }
                pc = self.resolve(&mut st, &mut out, end, lp)?;
                continue;
            }
            if !acts.is_empty() {
                pc = self.declare(&mut st, &mut out, &acts, pc, end, lp)?;
                continue;
            }
            if pc >= end {
                if st.any_pending(0) || !st.multi_assign.is_empty() {
                    bail!("values left pending at the end of a block ({pc})");
                }
                return Ok(out);
            }
            if st.multi_assign.is_empty() && !st.any_pending(0) && st.open.is_empty() {
                st.stmt_pc = pc;
                if let Some(next) = self.loop_at(&mut st, &mut out, pc, end, lp)? {
                    pc = next;
                    continue;
                }
            }
            match self.step(&mut st, &mut out, pc, end, lp)? {
                Flow::Next(n) => pc = n,
                Flow::Resolve => pc = self.resolve(&mut st, &mut out, end, lp)?,
            }
        }
    }

    /// `local` declarations for the locals `acts` starting at `pc`, in a
    /// `do ... end` with the rest of their scope if that ends before `end`.
    fn declare(&mut self, st: &mut State, out: &mut Vec<Stmt>, acts: &[usize], pc: usize, end: usize, lp: Loop) -> Result<usize> {
        let base = self.reg[acts[0]];
        let mut names = Vec::new();
        for (i, &v) in acts.iter().enumerate() {
            if self.reg[v] != base + i as u32 {
                bail!("locals starting at {pc} aren't consecutive registers");
            }
            names.push(self.name_of(&self.p.locvars[v].name)?);
            self.declared[v] = true;
        }
        let n = acts.len() as u32;
        // Values are pending in the new locals' registers (none pending above).
        if st.any_pending(base + n) || !st.multi_assign.is_empty() {
            bail!("values pending above locals declared at {pc}");
        }
        let top = (base..base + n).rev().find(|&r| !matches!(st.regs.get(r as usize), Some(Slot::Empty) | None)).map_or(base, |r| r + 1);
        let mut kind = None;
        if n == 1
            && top == base + 1
            && let Some(Slot::Val(Expr::Function(_))) = st.regs.get(base as usize)
            && let Slot::Val(Expr::Function(f)) = std::mem::replace(st.reg(base), Slot::Empty)
        {
            kind = Some(StmtKind::LocalFunction(names[0].clone(), *f));
        }
        let kind = match kind {
            Some(k) => k,
            None => {
                // The registers of the new locals that hold no value were
                // never written: only the first `top - base` have values.
                for r in base..top {
                    if matches!(st.regs[r as usize], Slot::Empty) {
                        bail!("local {r} declared at {pc} has no value");
                    }
                }
                let mut values = self.take_list(st, base, top, pc.saturating_sub(1))?;
                // Trailing nils are what a bare `local a, b` loads, unless a
                // single-result call sits before them.
                while matches!(values.last(), Some(Expr::Nil)) && !matches!(values.iter().rev().nth(1), Some(Expr::Call(_))) {
                    values.pop();
                }
                if values.len() > names.len() {
                    bail!("more values than locals");
                }
                StmtKind::Local(names, values)
            }
        };
        let line = def_line(self.line(st.stmt_pc), &kind);
        let decl = Stmt { line, kind };
        let scope_end = self.p.locvars[acts[0]].endpc;
        st.stmt_pc = pc;
        if scope_end < end && scope_end >= pc {
            if st.any_pending(0) || !st.open.is_empty() {
                bail!("a scoped local inside an expression");
            }
            let mut body = vec![decl];
            body.extend(self.block(pc, scope_end, lp)?);
            out.push(Stmt { line, kind: StmtKind::Do(body) });
            *st = State::new(self.p.maxstacksize as usize, scope_end);
            return Ok(scope_end);
        }
        out.push(decl);
        Ok(pc)
    }

    /// Whether `pc` is a `repeat` loop's head: a later jump in the block
    /// goes back to it.
    fn is_repeat_head(&self, st: &State, pc: usize, end: usize, lp: Loop) -> bool {
        st.open.is_empty() && self.repeat_end(pc, end, lp).is_some()
    }

    /// The jump back to `pc` ending a `repeat` that starts there (not the
    /// one of the `repeat` being walked, `lp`, if it starts there too).
    fn repeat_end(&self, pc: usize, end: usize, lp: Loop) -> Option<usize> {
        let end = match lp.until {
            Some((head, j)) if head == pc => j,
            _ => end,
        };
        (pc + 1..end).rev().find(|&j| self.code[j].op == Op::Jmp && self.jmp_target(j) == pc)
    }

    /// Loops starting at `pc`, or `None`.
    fn loop_at(&mut self, _st: &mut State, out: &mut Vec<Stmt>, pc: usize, end: usize, lp: Loop) -> Result<Option<usize>> {
        let i = self.code[pc];
        let line = self.line(pc);
        // repeat ... until
        if let Some(j) = self.repeat_end(pc, end, lp) {
            let inner = Loop { brk: Some(j + 1), cont: None, until: Some((pc, j)) };
            let mut body = self.block(pc, j + 1, inner)?;
            let cond = match body.pop() {
                Some(Stmt { kind: StmtKind::Repeat(b, c), .. }) if b.is_empty() => c,
                _ => bail!("repeat at {pc} without an until"),
            };
            out.push(Stmt { line, kind: StmtKind::Repeat(body, cond) });
            return Ok(Some(j + 1));
        }
        if i.op == Op::Jmp {
            let t = self.jmp_target(pc);
            if Some(t) == lp.brk {
                out.push(Stmt { line, kind: StmtKind::Break });
                return Ok(Some(pc + 1));
            }
            if Some(t) == lp.cont {
                out.push(Stmt { line, kind: StmtKind::Continue });
                return Ok(Some(pc + 1));
            }
            if t == pc + 1 {
                return Ok(Some(pc + 1));
            }
            if let Some(until) = lp.until
                && t == until.0
                && pc == until.1
            {
                // `until false`: a plain jump back.
                out.push(Stmt { line, kind: StmtKind::Repeat(Vec::new(), Expr::False) });
                return Ok(Some(pc + 1));
            }
            if t > pc + 1 && t <= end {
                // while: the condition at `t` ends in a jump back to pc + 1.
                if let Some(j) = self.while_end(pc, t, end) {
                    let cond = self.cond_region(t, j + 1, pc + 1)?;
                    let body = self.block(pc + 1, t, Loop { brk: Some(j + 1), cont: Some(t), until: None })?;
                    out.push(Stmt { line: self.line(t), kind: StmtKind::While(cond, body) });
                    return Ok(Some(j + 1));
                }
                // `if false then ... end` (or `while false`): dead code.
                let body = self.block(pc + 1, t, lp)?;
                out.push(Stmt { line, kind: StmtKind::If(Expr::False, body, None) });
                return Ok(Some(t));
            }
            bail!("jump at {pc} to {t} doesn't fit a structure");
        }
        if i.op == Op::Close {
            return Ok(Some(pc + 1));
        }
        Ok(None)
    }

    /// The jump back to `pc + 1` that ends a `while` condition starting at
    /// `cond` (a `JMP` at `pc` to `cond`).
    fn while_end(&self, pc: usize, cond: usize, end: usize) -> Option<usize> {
        let mut found = None;
        let mut k = cond;
        while k < end.max(cond + 1).min(self.code.len()) {
            let i = self.code[k];
            match i.op {
                Op::Jmp => {
                    let t = self.jmp_target(k);
                    if t == pc + 1 {
                        found = Some(k);
                    } else if t < cond {
                        break;
                    }
                }
                Op::Return | Op::TailCall | Op::ForLoop | Op::TForLoop | Op::TForPrep | Op::Close | Op::SetGlobal | Op::SetUpval => break,
                _ => {}
            }
            if found.is_none() && k > cond + 1000 {
                break;
            }
            k += 1;
        }
        found
    }

    /// A loop condition alone in `start..end`, which jumps to `target` when
    /// true: the expression.
    fn cond_region(&mut self, start: usize, end: usize, target: usize) -> Result<Expr> {
        if self.code[start].op == Op::Jmp && start + 1 == end && self.jmp_target(start) == target {
            return Ok(Expr::True);
        }
        let mut st = State::new(self.p.maxstacksize as usize, start);
        let mut out = Vec::new();
        let mut pc = start;
        while pc < end {
            if let Some(f) = self.value_end(&mut st, &mut out, pc)? {
                match f {
                    Flow::Next(n) => {
                        pc = n;
                        continue;
                    }
                    Flow::Resolve => bail!("statement in a loop condition"),
                }
            }
            if self.is_statement(&st, pc) {
                bail!("statement in a loop condition at {pc}");
            }
            match self.step(&mut st, &mut out, pc, end, Loop::default())? {
                Flow::Next(n) => pc = n,
                Flow::Resolve => bail!("statement in a loop condition"),
            }
        }
        if !out.is_empty() || st.any_pending(0) {
            bail!("statement in a loop condition");
        }
        let mut items: Vec<Item> = st.open.into_iter().map(Item::from_atom).collect::<Result<_>>()?;
        if items.is_empty() || items.last().unwrap().end != end {
            bail!("loop condition doesn't end at its region's end");
        }
        reduce(&mut items, None)?;
        match items.as_slice() {
            [Item { kind: IKind::Cond(e), target: t, .. }] if *t == target => Ok(e.clone()),
            _ => bail!("loop condition doesn't reduce"),
        }
    }

    /// The `until` condition from the open atoms at the end of a `repeat`.
    fn until_cond(&mut self, st: &mut State, lp: Loop) -> Result<Option<Expr>> {
        let (head, j) = lp.until.unwrap();
        let mut items: Vec<Item> = st.open.iter().cloned().map(Item::from_atom).collect::<Result<_>>()?;
        if items.last().is_none_or(|i| i.end != j + 1) {
            return Ok(None);
        }
        if reduce(&mut items, None).is_err() {
            return Ok(None);
        }
        match items.as_slice() {
            [Item { kind: IKind::Cond(e), target, .. }] if *target == head => {
                if st.any_pending(0) {
                    bail!("values pending at an until");
                }
                st.open.clear();
                Ok(Some(e.clone().negate(true)))
            }
            _ => Ok(None),
        }
    }

    /// Ends the open condition as an `if`: the longest run of its atoms that
    /// reduces to one jump forward within the block.
    fn resolve(&mut self, st: &mut State, out: &mut Vec<Stmt>, end: usize, lp: Loop) -> Result<usize> {
        let atoms = std::mem::take(&mut st.open);
        for k in (0..atoms.len()).rev() {
            let mut items: Vec<Item> = match atoms[..=k].iter().cloned().map(Item::from_atom).collect::<Result<Vec<_>>>() {
                Ok(i) => i,
                Err(_) => continue,
            };
            if reduce(&mut items, None).is_err() {
                continue;
            }
            let [Item { kind: IKind::Cond(e), target: f, .. }] = items.as_slice() else { continue };
            let (e, f) = (e.clone(), *f);
            let t = atoms[k].end;
            if f < t {
                continue;
            }
            let Some(f) = self.natural_end(t, f, end) else { continue };
            let snap = atoms[k].snapshot.clone().ok_or("atom without a snapshot")?;
            if snap.any_pending(0) || !snap.multi_assign.is_empty() {
                bail!("values pending after an if condition at {}", atoms[k].at);
            }
            let line = self.line(snap.stmt_pc);
            let cond = e.negate(true);
            // A forward jump ending the `then` block skips an `else` (unless
            // it's a `break` or `continue`).
            let (then_end, els_end) = if f > t && self.code[f - 1].op == Op::Jmp && !(f >= t + 2 && is_test(self.code[f - 2].op)) {
                let x = self.jmp_target(f - 1);
                let loop_jump = x > end && (Some(x) == lp.brk || Some(x) == lp.cont);
                match self.natural_end(f, x, end) {
                    // `else` with nothing in it: its jump lands just past it.
                    Some(x) if x >= f && !loop_jump => (f - 1, Some(x)),
                    _ => (f, None),
                }
            } else {
                (f, None)
            };
            let then = self.block(t, then_end, lp)?;
            let els = match els_end {
                Some(x) => Some(self.block(f, x, lp)?),
                None => None,
            };
            out.push(Stmt { line, kind: StmtKind::If(cond, then, els) });
            let next = els_end.unwrap_or(f);
            *st = State::new(self.p.maxstacksize as usize, next);
            return Ok(next);
        }
        bail!("condition at {} doesn't reduce to an if", atoms.first().map_or(0, |a| a.at))
    }

    /// Where a block starting at `start` whose jumps out go to `x` ends.
    /// Usually `x`, but 5.0's compiler threads a jump that would land on a
    /// new `JMP` through to that jump's target: so `x` may be a `while`'s
    /// condition (the block ends at the `while`'s first jump) or past the
    /// end of the enclosing block (ending at a jump there to `x`: an
    /// enclosing `else`'s or a `break`).
    fn natural_end(&self, start: usize, x: usize, end: usize) -> Option<usize> {
        if x <= end {
            let w = (start..x).find(|&e| self.code[e].op == Op::Jmp && self.jmp_target(e) == x && self.while_end(e, x, end).is_some());
            return Some(w.unwrap_or(x));
        }
        (start..=end.min(self.code.len() - 1)).rev().find(|&e| self.code[e].op == Op::Jmp && self.jmp_target(e) == x && !(e > 0 && is_test(self.code[e - 1].op)))
    }

    /// An `and` / `or` value ending at `pc`, put in its register.
    fn value_end(&mut self, st: &mut State, out: &mut Vec<Stmt>, pc: usize) -> Result<Option<Flow>> {
        let code = &self.code;
        let pair = |p: usize| -> Option<u32> {
            match (code.get(p), code.get(p + 1)) {
                (Some(a), Some(b)) if a.op == Op::LoadBool && a.b == 0 && a.c == 1 && b.op == Op::LoadBool && b.a == a.a && b.b == 1 && b.c == 0 => Some(a.a),
                _ => None,
            }
        };
        let (r, z, pf, final_pc) = if code[pc.min(code.len() - 1)].op == Op::Jmp && pc < code.len() && self.jmp_target(pc) == pc + 3 && let Some(r) = pair(pc + 1) {
            let z = self.ve_operand(st, r, pc)?;
            (r, Some(z), Some(pc + 1), pc + 3)
        } else if let Some(r) = pair(pc).filter(|_| !st.open.is_empty()) {
            (r, None, Some(pc), pc + 2)
        } else if let Some(a) = st.open.iter().rev().find(|a| {
            a.target == pc && match a.kind {
                AtomKind::Val(_, _, _, false) => true,
                // A plain test unless a value is waiting in its register.
                AtomKind::Val(_, _, r, true) => matches!(st.regs.get(r as usize), Some(Slot::Val(_) | Slot::Table(..))),
                _ => false,
            }
        }) {
            let AtomKind::Val(_, _, r, _) = a.kind else { unreachable!() };
            // A local declared with this value starts at `pc`: look before.
            let z = self.ve_operand(st, r, pc - 1)?;
            (r, Some(z), None, pc)
        } else {
            return Ok(None);
        };
        let (pf, pt) = (pf.unwrap_or(usize::MAX), pf.map_or(usize::MAX, |p| p + 1));
        // The atoms of this value: the longest run at the end whose jumps
        // all land inside it.
        let mut first = st.open.len();
        while first > 0 {
            let lo = st.open[first - 1].at;
            let fits = st.open[first - 1..].iter().all(|a| (a.target > lo && a.target <= final_pc) || a.target == pf || a.target == pt);
            if !fits {
                break;
            }
            first -= 1;
        }
        let atoms: Vec<Atom> = st.open.drain(first..).collect();
        let mut items: Vec<Item> = Vec::new();
        for a in atoms {
            // A test of a temporary in its own register is plain unless it
            // jumps to the value's end.
            let mut it = if matches!(a.kind, AtomKind::Val(_, _, _, true)) && a.target != final_pc { Item::from_atom(a)? } else { Item::value(a) };
            if let IKind::Cond(e) = &it.kind {
                if it.target == pt {
                    it.kind = IKind::Val(boolify(e.clone()), true);
                    it.target = final_pc;
                } else if it.target == pf {
                    it.kind = IKind::Val(boolify(e.clone()).negate(false), false);
                    it.target = final_pc;
                }
            }
            items.push(it);
        }
        let z = match z {
            Some(z) => z,
            None => {
                // The last comparison falls through to LOADBOOL false and
                // jumps to LOADBOOL true: it's the value itself.
                match items.pop() {
                    Some(Item { kind: IKind::Val(e, true), end, .. }) if end == pc => e,
                    _ => bail!("boolean value at {pc} without its comparison"),
                }
            }
        };
        let v = if items.is_empty() { z } else { reduce(&mut items, Some(z))?.ok_or("value didn't reduce")? };
        if self.is_local(r, final_pc - 1) {
            if !st.open.is_empty() {
                return Ok(Some(Flow::Resolve));
            }
            let name = Expr::Name(self.local_name(r, final_pc - 1)?);
            self.store(st, out, name, Val::E(v), final_pc - 1)?;
        } else {
            *st.reg(r) = Slot::Val(v);
        }
        Ok(Some(Flow::Next(final_pc)))
    }

    /// The last operand of an `and` / `or` value: pending in register `r`.
    fn ve_operand(&self, st: &mut State, r: u32, pc: usize) -> Result<Expr> {
        match std::mem::replace(st.reg(r), Slot::Empty) {
            Slot::Val(e) => Ok(e),
            Slot::Table(items, next, open_last, c) => finish_table(items, next, open_last, c, r),
            // `x = e or x`: the last operand is the local already there.
            Slot::Empty if self.is_local(r, pc) => Ok(Expr::Name(self.local_name(r, pc)?)),
            s => bail!("and/or value at {pc} without its last operand ({s:?})"),
        }
    }

    fn push_atom(&self, st: &mut State, kind: AtomKind, pc: usize) -> Result<usize> {
        let j = self.code.get(pc + 1).ok_or("conditional at the end of the code")?;
        if j.op != Op::Jmp {
            bail!("conditional at {pc} not followed by JMP");
        }
        let target = self.jmp_target(pc + 1);
        st.open.push(Atom { kind, target, end: pc + 2, at: pc, snapshot: None });
        let snap = st.clone();
        st.open.last_mut().unwrap().snapshot = Some(Box::new(snap));
        Ok(pc + 2)
    }

    /// One instruction (or a pattern starting at it).
    fn step(&mut self, st: &mut State, out: &mut Vec<Stmt>, pc: usize, end: usize, lp: Loop) -> Result<Flow> {
        let i = self.code[pc];
        let next = pc + 1;
        if self.is_statement(st, pc) && !st.open.is_empty() {
            return Ok(Flow::Resolve);
        }
        let _ = (end, lp);
        if let Some(n) = self.for_at(st, out, pc)? {
            return Ok(Flow::Next(n));
        }
        match i.op {
            Op::Move => {
                let v = self.take_val(st, i.b, pc)?;
                self.write(st, out, i.a, v, pc)?;
            }
            Op::LoadK => {
                let v = self.k(i.bx())?;
                self.write(st, out, i.a, Val::E(v), pc)?;
            }
            Op::LoadBool => {
                if i.c != 0 {
                    bail!("LOADBOOL that skips at {pc}");
                }
                self.write(st, out, i.a, Val::E(if i.b != 0 { Expr::True } else { Expr::False }), pc)?;
            }
            Op::LoadNil => {
                for r in i.a..=i.b {
                    self.write(st, out, r, Val::E(Expr::Nil), pc)?;
                }
            }
            Op::GetUpval => {
                let v = self.upval(i.b)?;
                self.write(st, out, i.a, Val::E(v), pc)?;
            }
            Op::GetGlobal => {
                let v = Expr::Global(self.kstr(i.bx())?);
                self.write(st, out, i.a, Val::E(v), pc)?;
            }
            Op::GetTable => {
                let t = self.take(st, i.b, pc)?;
                let k = self.rk(st, i.c, pc)?;
                self.write(st, out, i.a, Val::E(Expr::Index(Box::new(t), Box::new(k))), pc)?;
            }
            Op::SetGlobal => {
                let v = self.take_val(st, i.a, pc)?;
                let name = Expr::Global(self.kstr(i.bx())?);
                self.store(st, out, name, v, pc)?;
            }
            Op::SetUpval => {
                let v = self.take_val(st, i.a, pc)?;
                let u = self.upval(i.b)?;
                self.store(st, out, u, v, pc)?;
            }
            Op::SetTable => {
                if !self.is_local(i.a, pc) && matches!(st.regs.get(i.a as usize), Some(Slot::Table(..))) {
                    let k = self.rk(st, i.b, pc)?;
                    let v = self.rk(st, i.c, pc)?;
                    self.flush_array(st, i.a, None, pc)?;
                    let Slot::Table(items, ..) = st.reg(i.a) else { unreachable!() };
                    items.push(TableItem::Named(k, v, false));
                } else {
                    let t = self.take(st, i.a, pc)?;
                    let k = self.rk(st, i.b, pc)?;
                    let v = if i.c >= MAXSTACK { Val::E(self.k(i.c - MAXSTACK)?) } else { self.take_val(st, i.c, pc)? };
                    self.store(st, out, Expr::Index(Box::new(t), Box::new(k)), v, pc)?;
                }
            }
            Op::NewTable => {
                if self.writes_local(st, i.a, pc) {
                    bail!("NEWTABLE into a local");
                }
                *st.reg(i.a) = Slot::Table(Vec::new(), i.a + 1, false, i.c);
            }
            Op::Method => {
                let obj = self.take(st, i.b, pc)?;
                let key = self.rk(st, i.c, pc)?;
                let Expr::Str(name) = key else { bail!("SELF with a non-string key") };
                if !super::ast::is_name(&name) {
                    bail!("SELF with a key that isn't a name");
                }
                if self.is_local(i.a, pc) || self.is_local(i.a + 1, pc) {
                    bail!("SELF into a local");
                }
                *st.reg(i.a) = Slot::Method(obj, name);
                *st.reg(i.a + 1) = Slot::SelfArg;
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Pow | Op::BAnd | Op::BOr | Op::BShl | Op::BShr => {
                let op = match i.op {
                    Op::Add => BinOp::Add,
                    Op::Sub => BinOp::Sub,
                    Op::Mul => BinOp::Mul,
                    Op::Div => BinOp::Div,
                    Op::Pow => BinOp::Pow,
                    Op::BAnd => BinOp::BAnd,
                    Op::BOr => BinOp::BOr,
                    Op::BShl => BinOp::BShl,
                    _ => BinOp::BShr,
                };
                let a = self.rk(st, i.b, pc)?;
                let b = self.rk(st, i.c, pc)?;
                self.write(st, out, i.a, Val::E(Expr::Bin(op, Box::new(a), Box::new(b))), pc)?;
            }
            Op::Unm => {
                let a = self.take(st, i.b, pc)?;
                self.write(st, out, i.a, Val::E(Expr::Neg(Box::new(a))), pc)?;
            }
            Op::Not => {
                let a = self.take(st, i.b, pc)?;
                self.write(st, out, i.a, Val::E(Expr::Not(Box::new(a))), pc)?;
            }
            Op::Concat => {
                let mut parts = Vec::new();
                for r in i.b..=i.c {
                    parts.push(self.take(st, r, pc)?);
                }
                self.write(st, out, i.a, Val::E(Expr::Concat(parts)), pc)?;
            }
            Op::Eq | Op::Lt | Op::Le => {
                let (b_reg, c_reg) = (i.b < MAXSTACK && !self.is_local(i.b, pc), i.c < MAXSTACK && !self.is_local(i.c, pc));
                let a = self.rk(st, i.b, pc)?;
                let b = self.rk(st, i.c, pc)?;
                // Both temporaries in reverse order: the source had `>` (the
                // compiler swaps `a > b` to `b < a`). A constant on the left of
                // `<` is far more often `x > 5` too (it only orders the
                // constants).
                let swap = (b_reg && c_reg && i.b > i.c) || (i.op != Op::Eq && i.b >= MAXSTACK && i.c < MAXSTACK);
                let op = match (i.op, swap) {
                    (Op::Eq, _) => CmpOp::Eq,
                    (Op::Lt, false) => CmpOp::Lt,
                    (Op::Le, false) => CmpOp::Le,
                    (Op::Lt, true) => CmpOp::Gt,
                    _ => CmpOp::Ge,
                };
                let (x, y) = if swap { (b, a) } else { (a, b) };
                let mut e = Expr::Cmp(op, Box::new(x), Box::new(y));
                if i.a == 0 {
                    e = e.negate(true);
                }
                return self.push_atom(st, AtomKind::Cond(e), pc).map(Flow::Next);
            }
            Op::Test => {
                let x = self.take(st, i.b, pc)?;
                let kind = if i.a != i.b {
                    AtomKind::Val(x, i.c != 0, i.a, false)
                } else if !self.is_local(i.a, pc) {
                    AtomKind::Val(x, i.c != 0, i.a, true)
                } else {
                    AtomKind::Cond(if i.c != 0 { x } else { x.negate(true) })
                };
                return self.push_atom(st, kind, pc).map(Flow::Next);
            }
            Op::Call | Op::TailCall => {
                let call = self.call(st, i, pc)?;
                if i.op == Op::TailCall {
                    if !matches!(self.code.get(pc + 1), Some(Instr { op: Op::Return, b: 0, .. })) {
                        bail!("TAILCALL without RETURN");
                    }
                    self.emit(st, out, StmtKind::Return(vec![call]), pc + 1);
                    return Ok(Flow::Next(pc + 2));
                }
                match i.c {
                    0 => *st.reg(i.a) = Slot::Open(call),
                    1 => self.emit(st, out, StmtKind::Call(call), pc),
                    2 => self.write(st, out, i.a, Val::E(call), pc)?,
                    c => {
                        let id = st.multis.len();
                        st.multis.push((call, c as usize - 1));
                        for k in 0..c - 1 {
                            self.write(st, out, i.a + k, Val::Piece(id, k as usize), pc)?;
                        }
                    }
                }
            }
            Op::Return => {
                let mut values = if i.b == 0 { self.take_open_list(st, i.a, pc)? } else { self.take_list(st, i.a, i.a + i.b - 1, pc)? };
                if i.b != 0 {
                    paren_last(&mut values);
                }
                self.emit(st, out, StmtKind::Return(values), pc);
            }
            Op::SetList | Op::SetListO => {
                let n = i.bx() % FIELDS_PER_FLUSH + 1;
                self.flush_array(st, i.a, if i.op == Op::SetList { Some(i.a + n + 1) } else { None }, pc)?;
                let Slot::Table(_, next, open_last, _) = st.reg(i.a) else { bail!("SETLIST without a table") };
                *next = i.a + 1;
                *open_last = i.op == Op::SetListO;
            }
            Op::Closure => {
                let child = self.p.protos.get(i.bx() as usize).ok_or("closure index out of range")?;
                let mut ups = Vec::new();
                for u in 0..child.nups as usize {
                    let ps = self.code.get(pc + 1 + u).ok_or("closure upvalues past the end")?;
                    ups.push(match ps.op {
                        Op::Move => {
                            let after = pc + 1 + child.nups as usize;
                            match self.local_name(ps.b, pc) {
                                Ok(n) => Expr::Name(n),
                                // `local function f`: f is declared just after.
                                Err(_) => match self.p.locvars.iter().enumerate().find(|(v, l)| l.startpc == after && self.reg[*v] == ps.b) {
                                    Some((_, l)) => Expr::Name(self.name_of(&l.name)?),
                                    None => bail!("closure captures register {} that isn't a local", ps.b),
                                },
                            }
                        }
                        Op::GetUpval => self.upval(ps.b)?,
                        _ => bail!("bad closure pseudo-instruction"),
                    });
                }
                let f = function(child, ups, self.warnings);
                self.write(st, out, i.a, Val::E(Expr::Function(Box::new(f))), pc)?;
                return Ok(Flow::Next(pc + 1 + child.nups as usize));
            }
            Op::Close => {}
            Op::Jmp | Op::ForLoop | Op::TForLoop | Op::TForPrep => bail!("unstructured {:?} at {pc}", i.op),
        }
        Ok(Flow::Next(next))
    }

    /// Takes the array items pending above table register `t` (up to `to`,
    /// or the open call) into its constructor.
    fn flush_array(&self, st: &mut State, t: u32, to: Option<u32>, pc: usize) -> Result<()> {
        let Slot::Table(_, next, _, _) = st.reg(t).clone() else { bail!("not a table") };
        let vals = match to {
            Some(to) => self.take_list(st, next, to, pc)?,
            None if st.regs.iter().skip(next as usize).any(|s| matches!(s, Slot::Open(_))) => self.take_open_list(st, next, pc)?,
            None => {
                let top = (next as usize..st.regs.len()).take_while(|&r| !matches!(st.regs[r], Slot::Empty)).count() as u32;
                self.take_list(st, next, next + top, pc)?
            }
        };
        let n = vals.len() as u32;
        let Slot::Table(items, next, _, _) = st.reg(t) else { unreachable!() };
        items.extend(vals.into_iter().map(TableItem::Pos));
        *next += n;
        Ok(())
    }

    fn call(&self, st: &mut State, i: Instr, pc: usize) -> Result<Expr> {
        let (func, method) = match std::mem::replace(st.reg(i.a), Slot::Empty) {
            Slot::Method(obj, name) if !self.is_local(i.a, pc) => (obj, Some(name)),
            s => {
                *st.reg(i.a) = s;
                (self.take(st, i.a, pc)?, None)
            }
        };
        let first = if method.is_some() {
            if !matches!(st.reg(i.a + 1), Slot::SelfArg) {
                bail!("method call without its object");
            }
            *st.reg(i.a + 1) = Slot::Empty;
            i.a + 2
        } else {
            i.a + 1
        };
        let mut args = if i.b == 0 {
            self.take_open_list(st, first, pc)?
        } else {
            if i.a + i.b < first {
                bail!("method call without arguments");
            }
            self.take_list(st, first, i.a + i.b, pc)?
        };
        if i.b != 0 {
            paren_last(&mut args);
        }
        Ok(Expr::Call(Box::new(Call { func, method, args })))
    }
}

/// A numeric or generic `for` at `pc`, its start values pending.
impl FnCx<'_> {
    fn for_at(&mut self, st: &mut State, out: &mut Vec<Stmt>, pc: usize) -> Result<Option<usize>> {
        let i = self.code[pc];
        if self.is_for_prep(pc) {
            let t = self.jmp_target(pc + 1);
            let a = i.a;
            let start = self.take(st, a, pc)?;
            let limit = self.take(st, a + 1, pc)?;
            let step = self.take(st, a + 2, pc)?;
            if st.any_pending(0) {
                bail!("values pending at a for");
            }
            let var = self.declare_hidden(pc + 2, a, 3)?;
            self.check_no_write(pc + 2, t, a)?;
            let body = self.block(pc + 2, t, Loop { brk: Some(t + 1), cont: Some(t), until: None })?;
            let step = match step {
                Expr::Num(1.0) => None,
                s => Some(s),
            };
            self.emit(st, out, StmtKind::NumFor(var[0].clone(), start, limit, step, body), pc);
            return Ok(Some(t + 1));
        }
        if i.op == Op::TForPrep {
            let t = (pc as i64 + 1 + i.sbx() as i64) as usize;
            let Some(&lp) = self.code.get(t) else { bail!("TFORPREP past the end") };
            if lp.op != Op::TForLoop || lp.a != i.a || !matches!(self.code.get(t + 1), Some(j) if j.op == Op::Jmp) || self.jmp_target(t + 1) != pc + 1 {
                bail!("TFORPREP at {pc} without its loop");
            }
            let nvars = lp.c + 1;
            let a = i.a;
            let mut exprs = self.take_list(st, a, a + 2 + nvars, pc)?;
            while exprs.len() > 1 && matches!(exprs.last(), Some(Expr::Nil)) && !matches!(exprs.iter().rev().nth(1), Some(Expr::Call(_))) {
                exprs.pop();
            }
            if st.any_pending(0) {
                bail!("values pending at a for");
            }
            let names = self.declare_hidden(pc + 1, a, 2 + nvars)?;
            self.check_no_write(pc + 1, t, a + 2)?;
            let body = self.block(pc + 1, t, Loop { brk: Some(t + 2), cont: Some(t), until: None })?;
            self.emit(st, out, StmtKind::GenFor(names[2..].to_vec(), exprs, body), pc);
            return Ok(Some(t + 2));
        }
        Ok(None)
    }

    /// Marks the `n` locals a loop declares at `pc` (from register `a`) as
    /// declared, and returns their names (hidden ones as `_`).
    fn declare_hidden(&mut self, pc: usize, a: u32, n: u32) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for r in a..a + n {
            let v = (0..self.p.locvars.len()).find(|&v| !self.declared[v] && self.p.locvars[v].startpc == pc && self.reg[v] == r).ok_or_else(|| format!("loop local {r} at {pc} missing"))?;
            self.declared[v] = true;
            let name = &self.p.locvars[v].name;
            names.push(if name.starts_with(b"(") { "_".to_string() } else { self.name_of(name)? });
        }
        Ok(names)
    }

    /// Fails if `start..end` writes register `r` (a loop's control
    /// variable: 5.0 iterates on from what the body sets it to, Luau
    /// doesn't).
    fn check_no_write(&self, start: usize, end: usize, r: u32) -> Result<()> {
        for pc in start..end {
            let i = self.code[pc];
            let writes = match i.op {
                Op::Move | Op::LoadK | Op::LoadBool | Op::GetUpval | Op::GetGlobal | Op::GetTable | Op::NewTable | Op::Add | Op::Sub | Op::Mul | Op::Div | Op::BAnd | Op::BOr | Op::BShl | Op::BShr | Op::Pow | Op::Unm | Op::Not | Op::Concat | Op::Closure => i.a == r,
                Op::LoadNil => (i.a..=i.b).contains(&r),
                Op::Method => i.a == r || i.a + 1 == r,
                Op::Call => i.a == r || (i.c >= 2 && (i.a..i.a + i.c - 1).contains(&r)) || i.c == 0 && i.a <= r,
                Op::TForLoop => i.a + 2 <= r && r <= i.a + 2 + i.c,
                Op::Test => i.a == r && i.a != i.b,
                _ => false,
            };
            // A closure's pseudo-instructions aren't moves.
            let pseudo = (1..=pc.min(32)).any(|d| {
                let c = self.code[pc - d];
                c.op == Op::Closure && self.p.protos.get(c.bx() as usize).is_some_and(|p| p.nups as usize >= d)
            });
            if writes && !pseudo {
                bail!("loop body writes its control variable (register {r} at {pc})");
            }
        }
        Ok(())
    }
}

/// A statement defining a function starts on the `function` line, not on
/// its `end`'s (where the compiler puts the `CLOSURE`).
fn def_line(line: u32, kind: &StmtKind) -> u32 {
    let f = match kind {
        StmtKind::LocalFunction(_, f) => Some(f),
        StmtKind::Local(_, v) | StmtKind::Assign(_, v) => match v.first() {
            Some(Expr::Function(f)) => Some(&**f),
            _ => None,
        },
        _ => None,
    };
    match f {
        Some(f) if f.line > 0 && f.line < line => f.line,
        _ => line,
    }
}

fn is_test(op: Op) -> bool {
    matches!(op, Op::Eq | Op::Lt | Op::Le | Op::Test)
}

/// A single-result call last in a list prints in parentheses (else it
/// would pass all its results).
fn paren_last(values: &mut [Expr]) {
    if let Some(last) = values.last_mut()
        && matches!(last, Expr::Call(_))
    {
        let e = std::mem::replace(last, Expr::Nil);
        *last = Expr::Paren(Box::new(e));
    }
}

fn finish_table(mut items: Vec<TableItem>, next: u32, open_last: bool, hash: u32, r: u32) -> Result<Expr> {
    if next != r + 1 {
        bail!("table {r} read with array items not set");
    }
    if !open_last
        && let Some(TableItem::Pos(e @ Expr::Call(_))) = items.last_mut()
    {
        let c = std::mem::replace(e, Expr::Nil);
        *e = Expr::Paren(Box::new(c));
    }
    // The hash size counts only `name = v` fields, not `["name"] = v`:
    // bracket the last name keys until the count gives `NEWTABLE`'s size
    // (`floor(log2(n)) + 1`, 0 for none).
    let size = |n: u32| if n == 0 { 0 } else { 32 - n.leading_zeros() };
    let mut names = items.iter().filter(|it| matches!(it, TableItem::Named(Expr::Str(k), _, false) if super::ast::is_name(k))).count() as u32;
    for it in items.iter_mut().rev() {
        if size(names) <= hash {
            break;
        }
        if let TableItem::Named(Expr::Str(k), _, b @ false) = it
            && super::ast::is_name(k)
        {
            *b = true;
            names -= 1;
        }
    }
    Ok(Expr::Table(items))
}

fn boolify(e: Expr) -> Expr {
    if e.is_boolean() { e } else { e.not().not() }
}

/// Multiple-assignment values back to expressions, a multiple-result
/// call's pieces back to the call.
fn collapse(multis: &[(Expr, usize)], vals: Vec<Val>) -> Result<Vec<Expr>> {
    let mut out = Vec::new();
    let mut it = vals.into_iter().peekable();
    while let Some(v) = it.next() {
        match v {
            Val::E(e) => out.push(e),
            Val::Piece(id, 0) => {
                let (call, n) = multis[id].clone();
                for k in 1..n {
                    match it.next() {
                        Some(Val::Piece(i2, k2)) if i2 == id && k2 == k => {}
                        _ => bail!("split multiple results in an assignment"),
                    }
                }
                out.push(call);
            }
            Val::Piece(..) => bail!("multiple results out of order"),
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
enum IKind {
    Cond(Expr),
    Val(Expr, bool),
}

#[derive(Clone, Debug)]
struct Item {
    kind: IKind,
    target: usize,
    end: usize,
}

impl Item {
    /// An atom in a condition.
    fn from_atom(a: Atom) -> Result<Item> {
        Ok(match a.kind {
            AtomKind::Cond(e) => Item { kind: IKind::Cond(e), target: a.target, end: a.end },
            AtomKind::Val(e, p, _, true) => Item { kind: IKind::Cond(if p { e } else { e.negate(true) }), target: a.target, end: a.end },
            AtomKind::Val(..) => bail!("a value test in a condition"),
        })
    }

    /// An atom in an `and` / `or` value.
    fn value(a: Atom) -> Item {
        match a.kind {
            AtomKind::Cond(e) => Item { kind: IKind::Cond(e), target: a.target, end: a.end },
            AtomKind::Val(e, p, _, _) => Item { kind: IKind::Val(e, p), target: a.target, end: a.end },
        }
    }
}

/// Reduces short-circuit jumps to one: rewrites the rightmost adjacent pair
/// (or, with `z`, the last item and the final operand) that's the same test
/// as one jump, while no other jump lands between them. With `z`, the
/// result is the value; without, `items` is left as one condition.
fn reduce(items: &mut Vec<Item>, mut z: Option<Expr>) -> Result<Option<Expr>> {
    loop {
        if items.is_empty() {
            return Ok(z);
        }
        if items.len() == 1 && z.is_none() {
            return Ok(None);
        }
        let n = items.len();
        let lands = |items: &[Item], at: usize, skip: (usize, usize)| items.iter().enumerate().any(|(j, it)| j != skip.0 && j != skip.1 && it.target == at);
        // The last item with the final operand.
        if let Some(zv) = &z
            && let IKind::Val(x, p) = &items[n - 1].kind
            && !lands(items, items[n - 1].end, (n - 1, n - 1))
        {
            let (x, zv) = (Box::new(x.clone()), Box::new(zv.clone()));
            z = Some(if *p { Expr::Or(x, zv) } else { Expr::And(x, zv) });
            items.pop();
            continue;
        }
        let mut done = false;
        for i in (0..n.saturating_sub(1)).rev() {
            if lands(items, items[i].end, (i, i + 1)) {
                continue;
            }
            let (a, b) = (&items[i], &items[i + 1]);
            let merged = match (&a.kind, &b.kind) {
                (IKind::Cond(e1), IKind::Cond(e2)) if a.target == b.target => Some(IKind::Cond(Expr::Or(Box::new(e1.clone()), Box::new(e2.clone())))),
                (IKind::Cond(e1), IKind::Cond(e2)) if a.target == b.end => Some(IKind::Cond(Expr::And(Box::new(e1.clone().negate(true)), Box::new(e2.clone())))),
                (IKind::Cond(e1), IKind::Val(x, p)) if a.target == b.end => Some(if *p {
                    IKind::Val(Expr::And(Box::new(e1.clone().negate(true)), Box::new(x.clone())), true)
                } else {
                    IKind::Val(Expr::Or(Box::new(e1.clone()), Box::new(x.clone())), false)
                }),
                (IKind::Val(x1, p1), IKind::Val(x2, p2)) if p1 == p2 && a.target == b.target => Some(if *p1 {
                    IKind::Val(Expr::Or(Box::new(x1.clone()), Box::new(x2.clone())), true)
                } else {
                    IKind::Val(Expr::And(Box::new(x1.clone()), Box::new(x2.clone())), false)
                }),
                _ => None,
            };
            if let Some(kind) = merged {
                let target = items[i + 1].target;
                let end = items[i + 1].end;
                items[i] = Item { kind, target, end };
                items.remove(i + 1);
                done = true;
                break;
            }
        }
        if !done {
            bail!("short-circuit jumps don't reduce");
        }
    }
}
