//! Lua 5.0's `ipairs` where it's used as a value rather than called.
//!
//! In Lua 5.0 `ipairs` is its own generator (`luaB_ipairs` in lbaselib.c):
//! `ipairs(t)` returns `ipairs, t, 0`, and `ipairs(t, i)` steps, returning
//! `i + 1, t[i + 1]` or nothing at the first nil. So `for _, v in ipairs, t
//! do` works in moho (ReUI's LINQ does it, and passes `ipairs` around as an
//! iterator). Luau's `ipairs` ignores the index, so such a loop never ends.
//!
//! The global stays the builtin: Luau's fast `for … in ipairs(t)` loops and
//! fastcalls depend on it. Instead each *value* use of the global (`in
//! ipairs, t`, `local f = ipairs`, an argument, `return ipairs`) becomes
//! `__ipairs50` (lua/shims/lua50_aliases.lua). Calls are left alone, and so
//! are fields (`t.ipairs`, `{ ipairs = … }`) and aliases of the global
//! (`local pairs, ipairs = pairs, ipairs`, `{ ipairs = ipairs }`), whose
//! later value uses are rewritten like the global's. A file that declares
//! `ipairs` as anything else (a local, a parameter, `function ipairs`, a
//! global assignment) is left as it is: a token scan can't tell which uses
//! that shadows. Same-line splice, so line numbers are kept.

use super::lexscan::{self, Tok};

const NAME: &str = "ipairs";
const SHIM: &str = "__ipairs50";

pub fn rewrite(source: &str) -> String {
    if !has_candidate(source) {
        return source.to_owned();
    }
    let Some(uses) = value_uses(source) else {
        return source.to_owned();
    };
    if uses.is_empty() {
        return source.to_owned();
    }
    let mut out = String::with_capacity(source.len() + uses.len() * (SHIM.len() - NAME.len()));
    let mut last = 0;
    for start in uses {
        out.push_str(&source[last..start]);
        out.push_str(SHIM);
        last = start + NAME.len();
    }
    out.push_str(&source[last..]);
    out
}

/// Cheap pre-filter: whether any `ipairs` word isn't directly followed by
/// `(` (the call almost every use is). Comments and strings count too; the
/// token scan sorts them out.
fn has_candidate(source: &str) -> bool {
    let b = source.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    source.match_indices(NAME).any(|(i, _)| {
        if i > 0 && word(b[i - 1]) {
            return false;
        }
        let mut j = i + NAME.len();
        if b.get(j).is_some_and(|&c| word(c)) {
            return false;
        }
        while b.get(j).is_some_and(u8::is_ascii_whitespace) {
            j += 1;
        }
        b.get(j) != Some(&b'(')
    })
}

const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or", "repeat", "return", "then",
    "true", "until", "while", "continue",
];

/// The byte offsets of the `ipairs` tokens to rewrite, or `None` when the
/// file declares its own `ipairs`.
fn value_uses(source: &str) -> Option<Vec<usize>> {
    let toks = lexscan::tokens(source);
    let text = |i: usize| toks.get(i).map_or("", |t| &source[t.1..t.2]);
    let punct = |i: usize, c: u8| toks.get(i).is_some_and(|t| t.0 == Tok::Punct(c));
    let ident = |i: usize| toks.get(i).is_some_and(|t| t.0 == Tok::Name) && !KEYWORDS.contains(&text(i));
    let is_ipairs = |i: usize| toks.get(i).is_some_and(|t| t.0 == Tok::Name) && text(i) == NAME;
    // A lone `=`: not `==`, nor the end of `~=`, `<=`, `>=`.
    let single_eq = |i: usize| text(i) == "=" && !(text(i + 1) == "=" && toks[i + 1].1 == toks[i].2);
    // Whether the token at `i` continues the expression before it.
    let continues = |i: usize| match toks.get(i).map(|t| t.0) {
        Some(Tok::Punct(b'(' | b'[' | b'{' | b'.' | b':')) | Some(Tok::Str) => true,
        Some(Tok::Op) => !matches!(text(i), ";"),
        Some(Tok::Name) => matches!(text(i), "and" | "or"),
        _ => false,
    };
    // Whether the `(` at `open` starts a function's parameter list.
    let params = |open: usize| {
        let mut j = open;
        loop {
            if j == 0 {
                return false;
            }
            j -= 1;
            if text(j) == "function" {
                return true;
            }
            if !ident(j) {
                return false;
            }
            if j >= 1 && (punct(j - 1, b'.') || punct(j - 1, b':')) {
                j -= 1;
                continue;
            }
            return j >= 1 && text(j - 1) == "function";
        }
    };
    // The start of item `k` of the expression list after the `=` at `eq`,
    // if the list reaches it within the statement.
    let item = |eq: usize, k: usize| {
        let mut depth = 0i32;
        let mut n = 0;
        let mut j = eq + 1;
        if k == 0 {
            return Some(j);
        }
        while j < toks.len() {
            match toks[j].0 {
                Tok::Punct(b'(' | b'[' | b'{') => depth += 1,
                Tok::Punct(b')' | b']' | b'}') => {
                    depth -= 1;
                    if depth < 0 {
                        return None;
                    }
                }
                Tok::Punct(b',') if depth == 0 => {
                    n += 1;
                    if n == k {
                        return Some(j + 1);
                    }
                }
                // A keyword, `;`, or two operands in a row: the statement ended.
                Tok::Name if depth == 0 && KEYWORDS.contains(&text(j)) && !matches!(text(j), "and" | "or" | "not" | "nil" | "true" | "false" | "function") => return None,
                Tok::Op if depth == 0 && text(j) == ";" => return None,
                Tok::Name | Tok::Number if depth == 0 && j > eq + 1 && !continues(j) && ends_operand(&toks, j - 1, text(j - 1)) => return None,
                _ => {}
            }
            j += 1;
        }
        None
    };

    let mut stack: Vec<u8> = Vec::new();
    let mut keep = vec![false; toks.len()];
    let mut uses = Vec::new();
    for i in 0..toks.len() {
        match toks[i].0 {
            Tok::Punct(c @ (b'(' | b'[' | b'{')) => stack.push(c),
            Tok::Punct(b')' | b']' | b'}') => {
                stack.pop();
            }
            _ => {}
        }
        if !is_ipairs(i) || keep[i] {
            continue;
        }
        let prev = i.checked_sub(1);
        if prev.is_some_and(|p| punct(p, b'.') || punct(p, b':')) {
            continue;
        }
        if prev.is_some_and(|p| text(p) == "function") {
            return None;
        }
        // A table key; `ipairs = ipairs` in a constructor keeps the builtin.
        if stack.last() == Some(&b'{') && single_eq(i + 1) && prev.is_some_and(|p| punct(p, b'{') || punct(p, b',') || text(p) == ";") {
            if is_ipairs(i + 2) && !continues(i + 3) {
                keep[i + 2] = true;
            }
            continue;
        }
        // The name list holding it, from `s` to its end `e` (exclusive).
        let mut s = i;
        while s >= 2 && punct(s - 1, b',') && ident(s - 2) {
            s -= 2;
        }
        let mut e = i + 1;
        while punct(e, b',') && ident(e + 1) {
            e += 2;
        }
        let before = s.checked_sub(1);
        let declared = match before.map(text) {
            Some("local") => true,
            Some("for") => return None,
            Some("(") if params(s - 1) => return None,
            _ => single_eq(e) && stack.last() != Some(&b'{'),
        };
        if declared {
            // Only an alias of the global is allowed: `local ipairs = ipairs`.
            let alias = single_eq(e) && item(e, (i - s) / 2).is_some_and(|r| is_ipairs(r) && !continues(r + 1));
            if !alias {
                return None;
            }
            if let Some(r) = item(e, (i - s) / 2) {
                keep[r] = true;
            }
            continue;
        }
        if matches!(toks.get(i + 1).map(|t| t.0), Some(Tok::Punct(b'(' | b'{')) | Some(Tok::Str)) {
            continue;
        }
        uses.push(toks[i].1);
    }
    Some(uses)
}

/// Whether the token at `i` can end an operand (so a name or number after
/// it starts a new statement).
fn ends_operand(toks: &[(Tok, usize, usize)], i: usize, text: &str) -> bool {
    match toks[i].0 {
        Tok::Name => !KEYWORDS.contains(&text) || matches!(text, "nil" | "true" | "false" | "end"),
        Tok::Number | Tok::Str | Tok::Punct(b')' | b']' | b'}') => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIM_SRC: &str = include_str!("../lua/shims/lua50_aliases.lua");

    fn eval(src: &str) -> String {
        let lua = mlua::Lua::new();
        lua.load(SHIM_SRC).exec().unwrap();
        lua.load(super::super::translate(src)).eval().unwrap()
    }

    #[test]
    fn rewrites_value_uses_only() {
        assert_eq!(rewrite("for _, v in ipairs, t do end"), "for _, v in __ipairs50, t do end");
        assert_eq!(rewrite("for _, v in ipairs(t) do end"), "for _, v in ipairs(t) do end");
        assert_eq!(rewrite("local f = ipairs return f"), "local f = __ipairs50 return f");
        assert_eq!(rewrite("g(t, ipairs) return ipairs"), "g(t, __ipairs50) return __ipairs50");
        assert_eq!(rewrite("x = { iter = ipairs }"), "x = { iter = __ipairs50 }");
        assert_eq!(rewrite("for _, n in ipairs {'a'} do end f(ipairs 'x')"), "for _, n in ipairs {'a'} do end f(ipairs 'x')");
        // Comments and strings are not code.
        assert_eq!(rewrite("-- in ipairs, t\nlocal s = 'ipairs, t'"), "-- in ipairs, t\nlocal s = 'ipairs, t'");
    }

    #[test]
    fn fields_and_aliases_keep_the_builtin() {
        for src in [
            "local f = t.ipairs local g = t:ipairs() t.ipairs = 1",
            "local e = { ipairs = ipairs, next = next }",
            "local e = { ipairs = 1 }",
        ] {
            assert_eq!(rewrite(src), src);
        }
        // Aliases of the global; later value uses of the alias are rewritten.
        assert_eq!(rewrite("local pairs, ipairs = pairs, ipairs\nfor _, v in ipairs, t do end"), "local pairs, ipairs = pairs, ipairs\nfor _, v in __ipairs50, t do end");
        assert_eq!(rewrite("local ipairs = ipairs\nlocal f = ipairs"), "local ipairs = ipairs\nlocal f = __ipairs50");
    }

    #[test]
    fn shadowing_leaves_the_file_alone() {
        for src in [
            "local ipairs = myiter for _, v in ipairs, t do end",
            "local a, ipairs = 1, myiter local f = ipairs",
            "local ipairs local f = ipairs",
            "local function ipairs() end local f = ipairs",
            "function ipairs() end local f = ipairs",
            "local function g(a, ipairs) return ipairs end",
            "local g = function(ipairs) return ipairs end",
            "function t.g(ipairs) return ipairs end",
            "for _, ipairs in x do end local f = ipairs",
            "ipairs = myiter local f = ipairs",
            "local ipairs = ipairs or myiter local f = ipairs",
            "local a, ipairs = ipairs local f = ipairs",
        ] {
            assert_eq!(rewrite(src), src, "{src}");
        }
        // An alias list stops at its statement's end.
        let src = "local a, ipairs = x\nlocal p, q = r, ipairs";
        assert_eq!(rewrite(src), src);
    }

    /// Lua 5.0's stepping: `for … in ipairs, t` runs and stops at the first nil.
    #[test]
    fn ipairs_as_iterator_steps_and_stops() {
        let src = "local t = { 'a', 'b', nil, 'd' }
            local s = ''
            for i, v in ipairs, t do s = s .. i .. v end
            local f = ipairs
            for i, v in f, t, 1 do s = s .. '|' .. i .. v end
            return s";
        assert_eq!(eval(src), "1a2b|2b");
    }

    /// LINQ's shape: `iterator(t, k)` with `iterator = ipairs` steps once;
    /// `iterator(t)` returns the generator, state and 0.
    #[test]
    fn ipairs_as_value_called_like_lua50() {
        let src = "local iterator = ipairs
            local k, v = iterator({ 'x', 'y' }, 1)
            local g, s, i = iterator({ 'x' })
            local none = select('#', iterator({ 'x' }, 1))
            return k .. v .. tostring(g == iterator) .. i .. none";
        assert_eq!(eval(src), "2ytrue00");
    }

    /// Without the rewrite this loop never ends (Luau's `ipairs` ignores the
    /// index); the guard turns a hang into a failure.
    #[test]
    fn ipairs_value_loop_terminates() {
        let src = "local n = 0
            for _, v in ipairs, { 1, 2, 3 } do
                n = n + 1
                if n > 100 then error('ipairs loop did not end') end
            end
            return tostring(n)";
        assert_eq!(eval(src), "3");
    }
}
