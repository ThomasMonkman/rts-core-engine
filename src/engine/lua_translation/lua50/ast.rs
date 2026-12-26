//! The decompiler's output tree and its printer.
//!
//! The printer writes Lua 5.0 source (moho's dialect where it differs: the
//! bitwise operators) for the rest of the translation to turn into Luau. It
//! adds the parentheses the tree's shape needs, so the source parses back to
//! the same tree, and pads with newlines so each statement starts on the
//! line its first instruction came from, where that's still ahead.

use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    BAnd,
    BOr,
    BShl,
    BShr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Nil,
    True,
    False,
    Num(f32),
    Str(Vec<u8>),
    /// A local, or an upvalue, by the name it's printed with.
    Name(String),
    /// Any other variable reference that's already printable (a fallback
    /// function's boxed upvalue, `__u1[1]`).
    Raw(String),
    Global(Vec<u8>),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Call>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Cmp(CmpOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Concat(Vec<Expr>),
    Table(Vec<TableItem>),
    Function(Box<Func>),
    /// `(e)`: one value of a call.
    Paren(Box<Expr>),
}

#[derive(Clone, Debug)]
pub struct Call {
    pub func: Expr,
    /// `obj:name(args)`: `func` is `obj`.
    pub method: Option<Vec<u8>>,
    pub args: Vec<Expr>,
}

#[derive(Clone, Debug)]
pub enum TableItem {
    Pos(Expr),
    /// `k = v`; with `true`, always `[k] = v`.
    Named(Expr, Expr, bool),
}

#[derive(Clone, Debug)]
pub struct Func {
    pub params: Vec<String>,
    pub vararg: bool,
    pub body: Vec<Stmt>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub line: u32,
    pub kind: StmtKind,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Local(Vec<String>, Vec<Expr>),
    LocalFunction(String, Func),
    Assign(Vec<Expr>, Vec<Expr>),
    Call(Expr),
    Return(Vec<Expr>),
    Break,
    Continue,
    If(Expr, Vec<Stmt>, Option<Vec<Stmt>>),
    While(Expr, Vec<Stmt>),
    Repeat(Vec<Stmt>, Expr),
    NumFor(String, Expr, Expr, Option<Expr>, Vec<Stmt>),
    GenFor(Vec<String>, Vec<Expr>, Vec<Stmt>),
    Do(Vec<Stmt>),
    /// Source text written as is (the dispatch-loop fallback's lines).
    Raw(String),
}

impl Expr {
    pub fn not(self) -> Expr {
        Expr::Not(Box::new(self))
    }

    /// Whether the value is always a boolean, so `not not e` is `e`.
    pub fn is_boolean(&self) -> bool {
        matches!(self, Expr::True | Expr::False | Expr::Cmp(..) | Expr::Not(_))
            || matches!(self, Expr::And(a, b) | Expr::Or(a, b) if a.is_boolean() && b.is_boolean())
    }

    /// `not self`, with the negation pushed in where that's the same test.
    /// `truth`: only the value's truth matters (a condition), so `not not
    /// e` may become `e` for any `e`.
    pub fn negate(self, truth: bool) -> Expr {
        match self {
            Expr::Not(e) if truth || e.is_boolean() => *e,
            Expr::Cmp(CmpOp::Eq, a, b) => Expr::Cmp(CmpOp::Ne, a, b),
            Expr::Cmp(CmpOp::Ne, a, b) => Expr::Cmp(CmpOp::Eq, a, b),
            Expr::And(a, b) if truth => Expr::Or(Box::new(a.negate(true)), Box::new(b.negate(true))),
            Expr::Or(a, b) if truth => Expr::And(Box::new(a.negate(true)), Box::new(b.negate(true))),
            Expr::True => Expr::False,
            Expr::False | Expr::Nil => Expr::True,
            e => e.not(),
        }
    }
}

/// Binding strength, as Lua 5.0's parser has it: (left, right).
fn bin_prio(op: BinOp) -> (u8, u8) {
    match op {
        BinOp::Add | BinOp::Sub => (6, 6),
        BinOp::Mul | BinOp::Div => (7, 7),
        BinOp::Pow => (10, 9),
        // Moho's bitwise operators: always printed in parentheses.
        BinOp::BAnd | BinOp::BOr | BinOp::BShl | BinOp::BShr => (100, 100),
    }
}

const UNARY: u8 = 8;
const ATOM: u8 = 100;

fn prec(e: &Expr) -> u8 {
    match e {
        Expr::Or(..) => 1,
        Expr::And(..) => 2,
        Expr::Cmp(..) => 3,
        Expr::Concat(v) if v.len() > 1 => 5,
        Expr::Bin(op, ..) => bin_prio(*op).0,
        Expr::Not(_) | Expr::Neg(_) => UNARY,
        Expr::Num(n) if n.is_sign_negative() => UNARY,
        _ => ATOM,
    }
}

pub const KEYWORDS: &[&str] = &[
    "and", "break", "continue", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or", "repeat", "return", "then",
    "true", "until", "while",
];

pub fn is_name(s: &[u8]) -> bool {
    !s.is_empty()
        && (s[0].is_ascii_alphabetic() || s[0] == b'_')
        && s.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        && !KEYWORDS.iter().any(|k| k.as_bytes() == s)
}

pub fn quote(s: &[u8], out: &mut String) {
    out.push('"');
    for &c in s {
        match c {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(c as char),
            _ => {
                let _ = write!(out, "\\{c:03}");
            }
        }
    }
    out.push('"');
}

/// A number constant as source that reads back as the same `f32`: Rust
/// prints the shortest decimal that does.
pub fn number(n: f32, out: &mut String) {
    if n.is_nan() {
        out.push_str("(0/0)");
    } else if n.is_infinite() {
        out.push_str(if n > 0.0 { "(1/0)" } else { "(-1/0)" });
    } else {
        let _ = write!(out, "{n}");
    }
}

pub struct Printer {
    pub out: String,
    line: u32,
    indent: usize,
    /// What goes before the next statement if it shares the line: nothing
    /// at the start of a line, a space after a block opener, else `; `.
    sep: Sep,
    /// Whether to pad to each statement's line (off for functions nested in
    /// a dispatch loop, whose lines mean nothing there).
    pad: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Sep {
    LineStart,
    Opener,
    Statement,
}

impl Printer {
    pub fn new() -> Printer {
        Printer { out: String::new(), line: 1, indent: 0, sep: Sep::LineStart, pad: true }
    }

    pub fn compact() -> Printer {
        Printer { pad: false, ..Printer::new() }
    }

    fn newline(&mut self) {
        self.out.push('\n');
        self.line += 1;
        self.sep = Sep::LineStart;
    }

    /// Moves to `line` (or a fresh line if it's behind) and indents.
    fn start(&mut self, line: u32, opens_with_paren: bool) {
        let line = if self.pad { line } else { 0 };
        if line > self.line || (line < self.line && self.sep != Sep::LineStart) || line == 0 && self.sep != Sep::LineStart {
            while self.line < line {
                self.newline();
            }
            if self.sep != Sep::LineStart {
                self.newline();
            }
        }
        match self.sep {
            Sep::LineStart => {
                for _ in 0..self.indent {
                    self.out.push('\t');
                }
                if opens_with_paren {
                    self.out.push(';');
                }
            }
            Sep::Opener => self.out.push(' '),
            Sep::Statement => self.out.push_str("; "),
        }
        self.sep = Sep::Statement;
    }

    /// `end` / `else` / `until`: on the same line for a one-line block.
    fn closer(&mut self, word: &str, opened_on: u32) {
        if self.line != opened_on && self.sep != Sep::LineStart {
            self.newline();
        }
        if self.sep == Sep::LineStart {
            for _ in 0..self.indent {
                self.out.push('\t');
            }
        } else {
            self.out.push(' ');
        }
        self.out.push_str(word);
        self.sep = Sep::Statement;
    }

    fn opener(&mut self) {
        self.sep = Sep::Opener;
    }

    pub fn block(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            self.stmt(s);
        }
    }

    fn body(&mut self, stmts: &[Stmt]) {
        self.opener();
        self.indent += 1;
        self.block(stmts);
        self.indent -= 1;
    }

    fn stmt(&mut self, s: &Stmt) {
        let mut text = String::new();
        let line = s.line;
        match &s.kind {
            StmtKind::Raw(t) => {
                self.start(line, false);
                self.out.push_str(t);
                self.line += t.matches('\n').count() as u32;
            }
            StmtKind::Local(names, values) => {
                text.push_str("local ");
                text.push_str(&names.join(", "));
                if !values.is_empty() {
                    text.push_str(" = ");
                    self.start(line, false);
                    self.out.push_str(&text);
                    self.exprs(values);
                    return;
                }
                self.start(line, false);
                self.out.push_str(&text);
            }
            StmtKind::LocalFunction(name, f) => {
                self.start(line, false);
                let _ = write!(self.out, "local function {name}");
                self.func_body(f, false);
            }
            StmtKind::Assign(targets, values) => {
                // `function a.b:c() ... end` for a closure stored in a name path.
                if let ([t], [Expr::Function(f)]) = (&targets[..], &values[..])
                    && let Some((path, method)) = func_name(t, f)
                {
                    self.start(line, false);
                    let _ = write!(self.out, "function {path}");
                    self.func_body(f, method);
                    return;
                }
                self.start(line, targets.first().is_some_and(starts_with_paren));
                for (i, e) in targets.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.expr(e, ATOM);
                }
                self.out.push_str(" = ");
                self.exprs(values);
            }
            StmtKind::Call(e) => {
                self.start(line, starts_with_paren(e));
                self.expr(e, 0);
            }
            StmtKind::Return(values) => {
                self.start(line, false);
                self.out.push_str("return");
                if !values.is_empty() {
                    self.out.push(' ');
                    self.exprs(values);
                }
            }
            StmtKind::Break => {
                self.start(line, false);
                self.out.push_str("break");
            }
            StmtKind::Continue => {
                self.start(line, false);
                self.out.push_str("continue");
            }
            StmtKind::If(cond, then, els) => {
                self.start(line, false);
                let opened = self.line;
                self.out.push_str("if ");
                self.expr(cond, 0);
                self.out.push_str(" then");
                self.body(then);
                let mut els = els.as_ref();
                while let Some(e) = els {
                    if let [Stmt { kind: StmtKind::If(c, t, e2), .. }] = &e[..] {
                        self.closer("elseif ", opened);
                        self.expr(c, 0);
                        self.out.push_str(" then");
                        self.body(t);
                        els = e2.as_ref();
                    } else {
                        self.closer("else", opened);
                        self.body(e);
                        break;
                    }
                }
                self.closer("end", opened);
            }
            StmtKind::While(cond, body) => {
                self.start(line, false);
                let opened = self.line;
                self.out.push_str("while ");
                self.expr(cond, 0);
                self.out.push_str(" do");
                self.body(body);
                self.closer("end", opened);
            }
            StmtKind::Repeat(body, cond) => {
                self.start(line, false);
                let opened = self.line;
                self.out.push_str("repeat");
                self.body(body);
                self.closer("until ", opened);
                self.expr(cond, 0);
            }
            StmtKind::NumFor(var, a, b, c, body) => {
                self.start(line, false);
                let opened = self.line;
                let _ = write!(self.out, "for {var} = ");
                self.expr(a, 0);
                self.out.push_str(", ");
                self.expr(b, 0);
                if let Some(c) = c {
                    self.out.push_str(", ");
                    self.expr(c, 0);
                }
                self.out.push_str(" do");
                self.body(body);
                self.closer("end", opened);
            }
            StmtKind::GenFor(names, exprs, body) => {
                self.start(line, false);
                let opened = self.line;
                let _ = write!(self.out, "for {} in ", names.join(", "));
                self.exprs(exprs);
                self.out.push_str(" do");
                self.body(body);
                self.closer("end", opened);
            }
            StmtKind::Do(body) => {
                self.start(line, false);
                let opened = self.line;
                self.out.push_str("do");
                self.body(body);
                // The decompiler adds these for scopes: no line of their own.
                let _ = opened;
                let here = self.line;
                self.closer("end", here);
            }
        }
    }

    fn func_body(&mut self, f: &Func, method: bool) {
        let opened = self.line;
        self.out.push('(');
        let params = if method { &f.params[1..] } else { &f.params[..] };
        self.out.push_str(&params.join(", "));
        if f.vararg {
            if !params.is_empty() {
                self.out.push_str(", ");
            }
            self.out.push_str("...");
        }
        self.out.push(')');
        self.body(&f.body);
        self.closer("end", opened);
    }

    fn exprs(&mut self, es: &[Expr]) {
        for (i, e) in es.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.expr(e, 0);
        }
    }

    fn expr(&mut self, e: &Expr, min: u8) {
        // Function bodies hold statements, which print with line padding
        // straight into `out`.
        let mut t = std::mem::take(&mut self.out);
        self.expr_to(e, min, &mut t);
        self.out = t;
    }

    /// Writes `e` to `out`, in parentheses if it binds looser than `min`.
    /// `out` is `self.out` itself or a scratch string; a function body
    /// always goes to `self.out` (it tracks lines), so scratch strings are
    /// only used for expressions without one.
    fn expr_to(&mut self, e: &Expr, min: u8, out: &mut String) {
        let p = prec(e);
        let paren = p < min;
        if paren {
            out.push('(');
        }
        match e {
            Expr::Nil => out.push_str("nil"),
            Expr::True => out.push_str("true"),
            Expr::False => out.push_str("false"),
            Expr::Num(n) => number(*n, out),
            Expr::Str(s) => quote(s, out),
            Expr::Name(n) | Expr::Raw(n) => out.push_str(n),
            Expr::Global(g) => {
                if is_name(g) {
                    out.push_str(std::str::from_utf8(g).unwrap());
                } else {
                    out.push_str("getfenv(1)[");
                    quote(g, out);
                    out.push(']');
                }
            }
            Expr::Index(t, k) => {
                self.prefix(t, out);
                match &**k {
                    Expr::Str(s) if is_name(s) => {
                        out.push('.');
                        out.push_str(std::str::from_utf8(s).unwrap());
                    }
                    k => {
                        out.push('[');
                        self.expr_to(k, 0, out);
                        out.push(']');
                    }
                }
            }
            Expr::Call(c) => {
                self.prefix(&c.func, out);
                if let Some(m) = &c.method {
                    out.push(':');
                    out.push_str(std::str::from_utf8(m).unwrap_or("_"));
                }
                out.push('(');
                for (i, a) in c.args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.expr_to(a, 0, out);
                }
                out.push(')');
            }
            Expr::Bin(op, a, b) => {
                let (l, r) = bin_prio(*op);
                let sym = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Pow => "^",
                    BinOp::BAnd => "&",
                    BinOp::BOr => "|",
                    BinOp::BShl => "<<",
                    BinOp::BShr => ">>",
                };
                let bitwise = l == 100;
                if bitwise {
                    out.push('(');
                }
                // Left-associative: an equal-priority left operand needs no
                // parentheses, a right one does (and the reverse for `^`).
                let (lmin, rmin) = if bitwise { (ATOM, ATOM) } else if l > r { (l + 1, r) } else { (l, r + 1) };
                self.expr_to(a, lmin, out);
                let _ = write!(out, " {sym} ");
                self.expr_to(b, rmin, out);
                if bitwise {
                    out.push(')');
                }
            }
            Expr::Cmp(op, a, b) => {
                let sym = match op {
                    CmpOp::Eq => "==",
                    CmpOp::Ne => "~=",
                    CmpOp::Lt => "<",
                    CmpOp::Le => "<=",
                    CmpOp::Gt => ">",
                    CmpOp::Ge => ">=",
                };
                self.expr_to(a, 3, out);
                let _ = write!(out, " {sym} ");
                self.expr_to(b, 4, out);
            }
            // `and` / `or` are associative (the same value, the same jumps),
            // so a right operand of the same operator needs no parentheses.
            Expr::And(a, b) => {
                self.expr_to(a, 2, out);
                out.push_str(" and ");
                self.expr_to(b, 2, out);
            }
            Expr::Or(a, b) => {
                self.expr_to(a, 1, out);
                out.push_str(" or ");
                self.expr_to(b, 1, out);
            }
            Expr::Not(a) => {
                out.push_str("not ");
                self.expr_to(a, UNARY, out);
            }
            Expr::Neg(a) => {
                out.push('-');
                let mut t = String::new();
                self.expr_to(a, UNARY, &mut t);
                if t.starts_with('-') {
                    out.push(' ');
                }
                out.push_str(&t);
            }
            Expr::Concat(v) => {
                // Right-associative, all at one level: an operand that is
                // itself a concatenation came from its own CONCAT.
                for (i, a) in v.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" .. ");
                    }
                    self.expr_to(a, if v.len() > 1 { 6 } else { min }, out);
                }
            }
            Expr::Table(items) => {
                out.push('{');
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    match it {
                        TableItem::Pos(v) => self.expr_to(v, 0, out),
                        TableItem::Named(Expr::Str(k), v, false) if is_name(k) => {
                            out.push_str(std::str::from_utf8(k).unwrap());
                            out.push_str(" = ");
                            self.expr_to(v, 0, out);
                        }
                        TableItem::Named(k, v, _) => {
                            out.push('[');
                            self.expr_to(k, 0, out);
                            out.push_str("] = ");
                            self.expr_to(v, 0, out);
                        }
                    }
                }
                out.push('}');
            }
            Expr::Function(f) => {
                // The body prints into `self.out` with line padding: move
                // what's been written so far there first.
                out.push_str("function");
                let before = std::mem::replace(&mut self.out, std::mem::take(out));
                self.func_body(f, false);
                *out = std::mem::replace(&mut self.out, before);
            }
            Expr::Paren(a) => {
                out.push('(');
                self.expr_to(a, 0, out);
                out.push(')');
            }
        }
        if paren {
            out.push(')');
        }
    }

    /// A prefix expression (called, indexed): a name, index, call or
    /// parenthesised expression; anything else gets parentheses.
    fn prefix(&mut self, e: &Expr, out: &mut String) {
        let ok = matches!(e, Expr::Name(_) | Expr::Raw(_) | Expr::Global(_) | Expr::Index(..) | Expr::Call(_) | Expr::Paren(_));
        if ok {
            self.expr_to(e, 0, out);
        } else {
            out.push('(');
            self.expr_to(e, 0, out);
            out.push(')');
        }
    }
}

/// Whether `e` prints starting with `(`: a statement that does needs a `;`
/// before it, or Lua reads it as a call of the line before.
fn starts_with_paren(e: &Expr) -> bool {
    match e {
        Expr::Paren(_) => true,
        Expr::Index(t, _) => starts_with_paren(t),
        Expr::Call(c) => starts_with_paren(&c.func),
        Expr::Name(_) | Expr::Raw(_) | Expr::Global(_) => false,
        _ => true,
    }
}

/// `a.b.c` (with `:c` for a method whose first parameter is `self`) when
/// `t` is a global or local name followed by identifier fields.
fn func_name(t: &Expr, f: &Func) -> Option<(String, bool)> {
    fn path(e: &Expr) -> Option<String> {
        match e {
            Expr::Name(n) => Some(n.clone()),
            Expr::Global(g) if is_name(g) => Some(String::from_utf8(g.clone()).ok()?),
            Expr::Index(t, k) => match &**k {
                Expr::Str(s) if is_name(s) => Some(format!("{}.{}", path(t)?, std::str::from_utf8(s).ok()?)),
                _ => None,
            },
            _ => None,
        }
    }
    let p = path(t)?;
    let method = matches!(t, Expr::Index(..)) && f.params.first().is_some_and(|s| s == "self");
    if method {
        let dot = p.rfind('.')?;
        Some((format!("{}:{}", &p[..dot], &p[dot + 1..]), true))
    } else {
        Some((p, false))
    }
}
