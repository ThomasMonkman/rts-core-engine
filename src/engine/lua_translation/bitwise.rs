//! Rewrites moho's bitwise operators to calls of the `__bit_*` helpers for
//! Luau, which has no bitwise operators.
//!
//! | moho      | Luau                  | metamethod |
//! |-----------|-----------------------|------------|
//! | `a & b`   | `__bit_and(a, b)`     | `__band`   |
//! | `a \| b`  | `__bit_or(a, b)`      | `__bor`    |
//! | `a ~ b`   | `__bit_xor(a, b)`     | `__pow`    |
//! | `~a`      | `__bit_not(a)`        | `__bnot`   |
//! | `a << b`  | `__bit_shl(a, b)`     | `__bshl`   |
//! | `a >> b`  | `__bit_shr(a, b)`     | `__bshr`   |
//! | `a ^ b`   | `__bit_xor(a, b)` (moho's `^` is XOR, see [`bit_fn`]) | `__pow` |
//!
//! The helpers (`lua/shims/lua50_aliases.lua`, in every VM) give numbers to
//! `bit32` (results unchanged) and dispatch metamethods otherwise, as moho's
//! opcodes do: 4z0t's UMT pipes query tables with `__bor`. The event names
//! are LuaPlus_1081.dll's metamethod table (`__index` .. `__call`, with
//! `__band`, `__bor`, `__bshl`, `__bshr`, `__pow` between `__div` and
//! `__unm`); moho has no unary-not or XOR opcode of its own, so `__bnot` is
//! Lua 5.3's name and XOR is `__pow`.
//!
//! Strategy: parse with `full_moon` (Lua 5.3 + Luau enabled together, so the
//! same grammar accepts both bitwise operators *and* Luau's `continue`), find
//! every bitwise expression, and splice `__bit_*` calls over their byte ranges
//! in the original source. Everything outside a bitwise expression — including
//! strings, comments, and formatting — is left byte-for-byte untouched, because
//! `full_moon` correctly classifies those as trivia rather than operators.

use full_moon::ast::{BinOp, Expression, UnOp};
use full_moon::node::Node;
use full_moon::visitors::Visitor;

use super::lexscan::{long_bracket_level, skip_comment, skip_long_bracket, skip_qstring};

pub fn rewrite(source: &str) -> String {
    // Cheap pre-scan: skip parsing entirely unless a real bitwise token exists
    // outside of strings/comments (the overwhelmingly common case).
    if !scan_for_bitwise(source) {
        return source.to_owned();
    }

    let Some(ast) = super::parse(source, "bitwise") else {
        return source.to_owned();
    };

    let mut collector = Collector::default();
    collector.visit_ast(&ast);
    let found = collector.found;
    splice(source, 0, source.len(), &found)
}

// ─── AST collection ────────────────────────────────────────────────────────────

/// `(start_byte, end_byte, expr)` of a bitwise-rooted expression.
type Found = (usize, usize, Expression);

#[derive(Default)]
struct Collector {
    /// Every bitwise-rooted expression, nested ones included.
    found: Vec<Found>,
}

impl Visitor for Collector {
    fn visit_expression(&mut self, expr: &Expression) {
        if is_bitwise_root(expr)
            && let Some((start, end)) = span(expr) {
            self.found.push((start, end, expr.clone()));
        }
    }
}

/// The bytes an expression covers, from its first token to its last.
/// (`Node::range` stops short of a closing `]`: `t[k]` ends at `k`.)
fn span(expr: &Expression) -> Option<(usize, usize)> {
    // Not the iterator's two ends: it yields a pair of brackets before
    // what they hold.
    expr.tokens().fold(None, |span, t| {
        let (s, e) = (t.token().start_position().bytes(), t.token().end_position().bytes());
        Some(span.map_or((s, e), |(a, b): (usize, usize)| (a.min(s), b.max(e))))
    })
}

/// Whether an expression's root operation is a bitwise one we rewrite. Sees
/// through parentheses so `(a | b)` counts as bitwise-rooted.
fn is_bitwise_root(expr: &Expression) -> bool {
    match expr {
        Expression::BinaryOperator { binop, .. } => bit_fn(binop).is_some(),
        Expression::UnaryOperator { unop: UnOp::Tilde(_), .. } => true,
        Expression::Parentheses { expression, .. } => is_bitwise_root(expression),
        _ => false,
    }
}

/// The `__bit_*` helper for a bitwise binary operator, or `None`.
///
/// `^` is moho's XOR, not power: the real game gives `2 ^ 0.5` = 2, `2 ^ 3`
/// = 1, `-2 ^ 2` = 0 (`^` binds tighter than unary minus, as power did),
/// operands truncated to unsigned 32 bits like the other bit operators, and
/// FAF's `DebugFunction.lua` notes `OPCODE.POW` "also BXOR". FAF relies on
/// it: `x ^ 0` truncates (`NavUtils.lua`, the Brackman pegs' launch delay).
/// Power is `math.pow`.
fn bit_fn(op: &BinOp) -> Option<&'static str> {
    match op {
        BinOp::Ampersand(_) => Some("__bit_and"),
        BinOp::Pipe(_) => Some("__bit_or"),
        BinOp::Tilde(_) | BinOp::Caret(_) => Some("__bit_xor"),
        BinOp::DoubleLessThan(_) => Some("__bit_shl"),
        BinOp::DoubleGreaterThan(_) => Some("__bit_shr"),
        _ => None,
    }
}

// ─── rendering ───────────────────────────────────────────────────────────────

/// Renders an expression to its Luau form. Bitwise operations become `__bit_*`
/// calls; every non-bitwise sub-expression is copied from the original source
/// (formatting and comments survive), with any bitwise expression nested
/// inside it rewritten in place (`a & (b + (c | d))`).
fn render(src: &str, expr: &Expression, found: &[Found]) -> String {
    match expr {
        Expression::BinaryOperator { lhs, binop, rhs } if bit_fn(binop).is_some() => format!(
            "{}({}, {})",
            bit_fn(binop).unwrap_or_default(),
            render(src, lhs, found),
            render(src, rhs, found)
        ),
        Expression::UnaryOperator { unop: UnOp::Tilde(_), expression } => {
            format!("__bit_not({})", render(src, expression, found))
        }
        // Drop redundant parens around a bitwise op — `__bit_*(…)` is already a
        // single atomic term, so the parens are never needed for precedence.
        Expression::Parentheses { expression, .. } if is_bitwise_root(expression) => {
            render(src, expression, found)
        }
        _ => match span(expr) {
            Some((s, e)) => splice(src, s, e, found),
            None => expr.to_string(),
        },
    }
}

/// The source in `start..end` with each outermost bitwise expression strictly
/// inside it replaced by its `__bit_*` rendering (nested ones are rendered by
/// [`render`] recursively, so splicing them separately would double-rewrite).
fn splice(src: &str, start: usize, end: usize, found: &[Found]) -> String {
    let candidates: Vec<&Found> = found
        .iter()
        .filter(|(s, e, _)| start <= *s && *e <= end && (*s, *e) != (start, end))
        .collect();
    let mut outer: Vec<&Found> = candidates
        .iter()
        .filter(|(s, e, _)| {
            !candidates.iter().any(|(os, oe, _)| os <= s && e <= oe && (os, oe) != (s, e))
        })
        .copied()
        .collect();
    outer.sort_by_key(|f| f.0);
    outer.dedup_by_key(|f| (f.0, f.1));
    let mut out = String::with_capacity(end - start);
    let mut at = start;
    for (s, e, expr) in outer {
        out.push_str(&src[at..*s]);
        out.push_str(&render(src, expr, found));
        at = *e;
    }
    out.push_str(&src[at..end]);
    out
}

// ─── pre-scan ────────────────────────────────────────────────────────────────

/// Fast byte scan: is there a bitwise operator outside of strings/comments?
fn scan_for_bitwise(src: &str) -> bool {
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = skip_qstring(b, i),
            b'[' => {
                let lvl = long_bracket_level(b, i);
                if lvl >= 0 { i = skip_long_bracket(b, i, lvl as usize); } else { i += 1; }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => i = skip_comment(b, i),
            b'&' | b'|' | b'^' => return true,
            b'<' if b.get(i + 1) == Some(&b'<') => return true,
            b'>' if b.get(i + 1) == Some(&b'>') => return true,
            b'~' if b.get(i + 1) != Some(&b'=') => return true,
            _ => i += 1,
        }
    }
    false
}

// ─── tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_band() {
        assert_eq!(rewrite("local x = a & b"), "local x = __bit_and(a, b)");
    }

    #[test]
    fn simple_bor() {
        assert_eq!(rewrite("local x = a | b"), "local x = __bit_or(a, b)");
    }

    #[test]
    fn simple_lshift() {
        assert_eq!(rewrite("local x = a << 2"), "local x = __bit_shl(a, 2)");
    }

    #[test]
    fn simple_rshift() {
        assert_eq!(rewrite("local x = a >> 2"), "local x = __bit_shr(a, 2)");
    }

    #[test]
    fn simple_bxor() {
        assert_eq!(rewrite("local x = a ~ b"), "local x = __bit_xor(a, b)");
    }

    #[test]
    fn simple_bnot() {
        assert_eq!(rewrite("local x = ~a"), "local x = __bit_not(a)");
    }

    #[test]
    fn init_lua_affinity() {
        let input = "processAffinityMask = systemAffinityMask & (systemAffinityMask << 2)";
        assert_eq!(
            rewrite(input),
            "processAffinityMask = __bit_and(systemAffinityMask, __bit_shl(systemAffinityMask, 2))"
        );
    }

    #[test]
    fn debug_function_mantissa() {
        let input = "local mantissa = (op & 0x1f) | (b << 5)";
        assert_eq!(
            rewrite(input),
            "local mantissa = __bit_or(__bit_and(op, 0x1f), __bit_shl(b, 5))"
        );
    }

    #[test]
    fn debug_function_mantissa2() {
        let input = "mantissa = mantissa | (c << 14)";
        assert_eq!(rewrite(input), "mantissa = __bit_or(mantissa, __bit_shl(c, 14))");
    }

    #[test]
    fn debug_function_if() {
        let input = "if op & 0x20 ~= 0 then end";
        assert_eq!(rewrite(input), "if __bit_and(op, 0x20) ~= 0 then end");
    }

    #[test]
    fn no_change_without_bitwise() {
        let input = "local x = a + b * c";
        assert_eq!(rewrite(input), input);
    }

    #[test]
    fn no_change_ne_operator() {
        let input = "if a ~= b then end";
        assert_eq!(rewrite(input), input);
    }

    #[test]
    fn bitwise_in_string_unchanged() {
        let input = r#"local s = "a & b""#;
        assert_eq!(rewrite(input), input);
    }

    #[test]
    fn bitwise_in_comment_unchanged() {
        let input = "-- R(A) := RK(B) & RK(C)\nlocal x = 1";
        assert_eq!(rewrite(input), input);
    }

    #[test]
    fn doc_comment_type_union_unchanged() {
        // LuaLS `|` type unions live in `---` comments and must not be touched,
        // even when the same file has real bitwise code.
        let input = "---@return number | nil\nlocal x = a | b";
        assert_eq!(rewrite(input), "---@return number | nil\nlocal x = __bit_or(a, b)");
    }

    #[test]
    fn coexists_with_continue() {
        // `continue` (Luau) and bitwise ops (Lua 5.3) in one chunk — the parser
        // accepts both, and `continue` round-trips untouched.
        let input = "for i = 1, 10 do\n    if i & 1 == 0 then continue end\nend";
        assert_eq!(
            rewrite(input),
            "for i = 1, 10 do\n    if __bit_and(i, 1) == 0 then continue end\nend"
        );
    }

    #[test]
    fn nested_in_call_args() {
        assert_eq!(rewrite("foo(a & b, c)"), "foo(__bit_and(a, b), c)");
    }

    #[test]
    fn caret_is_xor() {
        assert_eq!(rewrite("for k = 1, (0.5 * head) ^ 0 do end"), "for k = 1, __bit_xor((0.5 * head), 0) do end");
        // Binds tighter than unary minus: `-(2 ^ 2)`.
        assert_eq!(rewrite("r = -2 ^ 2"), "r = -__bit_xor(2, 2)");
        assert_eq!(rewrite("r = 2 ^ 3 ^ 2"), "r = __bit_xor(2, __bit_xor(3, 2))");
        assert_eq!(rewrite(r#"s = string.find(x, "^a")"#), r#"s = string.find(x, "^a")"#);
    }

    #[test]
    fn nested_inside_plain_expression() {
        assert_eq!(rewrite("r = x & (y + (a | b))"), "r = __bit_and(x, (y + __bit_or(a, b)))");
        assert_eq!(rewrite("r = f(a ^ 1, g(b | c))"), "r = f(__bit_xor(a, 1), g(__bit_or(b, c)))");
    }

    #[test]
    fn operand_ending_in_an_index() {
        assert_eq!(rewrite("x = b[1] ^ 3"), "x = __bit_xor(b[1], 3)");
        assert_eq!(rewrite("x = t[a[M.p]] + b[M.q] ^ 3"), "x = t[a[M.p]] + __bit_xor(b[M.q], 3)");
        assert_eq!(rewrite("x = (a | b[i]) + c[j]"), "x = __bit_or(a, b[i]) + c[j]");
        assert_eq!(rewrite("x = f(a)[1] & m[2] -- c"), "x = __bit_and(f(a)[1], m[2]) -- c");
    }

    #[test]
    fn xor_not_confused_with_ne() {
        assert_eq!(rewrite("local x = a ~ b ~= c"), "local x = __bit_xor(a, b) ~= c");
    }

    fn run(src: &str) -> mlua::Result<String> {
        let lua = mlua::Lua::new();
        lua.load(include_str!("../lua/shims/lua50_aliases.lua")).exec()?;
        lua.load(rewrite(src)).eval()
    }

    /// Numbers give `bit32`'s results, as before (`^` is XOR; numeric
    /// strings convert like moho's arithmetic).
    #[test]
    fn numbers_keep_bit32_results() {
        let r = run("return table.concat({ 0xf0 | 0x0f, 0xff & 0x3c, 6 ^ 3, 5 ~ 1, ~0, 1 << 4, 256 >> 4, 2.7 ^ 0, -1 >> 28, '12' | 1 }, ',')").unwrap();
        assert_eq!(r, "255,60,5,4,4294967295,16,16,2,15,13");
    }

    /// A table operand calls its metamethod, the first operand's before the
    /// second's (UMT's `Fun.enumerate(t) | Fun.where(f)`).
    #[test]
    fn tables_call_metamethods() {
        let r = run(
            "local Q = setmetatable({}, { __bor = function(a, b) return 'bor:' .. tostring(type(a)) .. ',' .. tostring(type(b)) end,
                                          __band = function() return 'band' end, __pow = function() return 'pow' end,
                                          __bshl = function() return 'bshl' end, __bshr = function() return 'bshr' end,
                                          __bnot = function() return 'bnot' end })
             local first = setmetatable({}, { __bor = function() return 'first' end })
             return table.concat({ Q | 1, 1 | Q, Q & 1, Q ^ 1, Q ~ 1, Q << 1, Q >> 1, ~Q, first | Q }, ' ')",
        )
        .unwrap();
        assert_eq!(r, "bor:table,number bor:number,table band pow pow bshl bshr bnot first");
    }

    /// No metamethod: Lua 5.0's arithmetic error, at the operator's line.
    #[test]
    fn non_number_without_metamethod_errors() {
        let e = run("local t = {}\nreturn t | 1").unwrap_err().to_string();
        assert!(e.contains("attempt to perform arithmetic on a table value"), "{e}");
        assert!(e.contains(":2:"), "{e}");
        let e = run("return 1 & nil").unwrap_err().to_string();
        assert!(e.contains("attempt to perform arithmetic on a nil value"), "{e}");
    }
}
