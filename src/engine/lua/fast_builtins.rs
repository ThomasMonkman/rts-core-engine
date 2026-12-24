//! Luau's shortcuts for the standard functions (`type`, `math.floor`,
//! `string.sub`...), which run them without a Lua call.
//!
//! Upstream only takes them in a "safe" environment, one whose globals never
//! change; the game's scripts and mods do replace globals, so ours never is.
//! The vendored VM (`RTS-CORE-ENGINE FASTBUILTIN`) takes one while its global
//! is still the library's own function instead: `table.insert`, which
//! `shims/table_getn.lua` replaces, never is. [`refresh`] looks at the
//! globals again, before every script file loads and at every tick, so a
//! replacement made by a mod counts from then on. (`pairs`, `ipairs` and
//! `for k, v in t` loops need none of this: the VM looks at the loop's own
//! generator.)

use mlua::{Lua, ffi};

unsafe extern "C-unwind" {
    fn lua_rts_fastbuiltins(state: *mut ffi::lua_State);
}

/// On a new VM, before anything replaces a global: records the library's
/// functions and turns the shortcuts on.
pub fn enable(lua: &Lua) {
    // SAFETY: only reads the globals and writes the VM's own flags.
    let _ = unsafe { lua.exec_raw::<()>((), |l| lua_rts_fastbuiltins(l)) };
}

/// Turns the shortcut off for functions replaced since (and on again for
/// those put back). Makes no Lua object once the VM is prepared for
/// keyframes.
pub fn refresh(lua: &Lua) {
    if super::heap_snapshot::is_prepared(lua) {
        let _ = super::heap_snapshot::with_raw_state(lua, |l| unsafe { lua_rts_fastbuiltins(l) });
    } else {
        enable(lua);
    }
}

#[cfg(test)]
mod tests {
    use mlua::prelude::*;

    fn vm() -> Lua {
        let lua = Lua::new();
        super::enable(&lua);
        crate::engine::api::shims::register(&lua).unwrap();
        super::refresh(&lua);
        lua
    }

    /// The shims' `table.insert` and `unpack` still run (Lua 5.0's sizes).
    #[test]
    fn the_shims_are_not_bypassed() {
        let r: String = vm()
            .load(
                "local t = { n = 0 } table.insert(t, 'a')
                 local u = { 1, 2, 3 } table.insert(u, 4) u[4] = nil
                 return t.n .. ' ' .. table.getn(u) .. ' ' .. select('#', unpack({ n = 3 }))",
            )
            .eval()
            .unwrap();
        assert_eq!(r, "1 4 3");
    }

    /// A function a mod replaces is called from then on, by code loaded
    /// before too, and in an environment of its own.
    #[test]
    fn a_replaced_function_is_called() {
        let lua = vm();
        let f: LuaFunction = lua.load("return function() return math.floor(2.5) .. type(1) end").eval().unwrap();
        assert_eq!(f.call::<String>(()).unwrap(), "2number");
        lua.load("local f = math.floor math.floor = function(x) return f(x) + 10 end").exec().unwrap();
        lua.load("rawset(_G, 'type', function() return 'mine' end)").exec().unwrap();
        super::refresh(&lua);
        assert_eq!(f.call::<String>(()).unwrap(), "12mine");
    }

    /// Loops give what stepping with `next` / `ipairs` gives, through every
    /// way the scripts write them, with entries taken out on the way.
    #[test]
    fn loops_walk_as_next_does() {
        let r: bool = vm()
            .load(
                "local function make()
                     local t = {}
                     for i = 1, 40 do t[i] = i * 3 end
                     for i = 1, 40 do t['k' .. i] = i end
                     t[7] = nil t[200] = 5 t.k9 = nil
                     return t
                 end
                 local function str(k, v) return tostring(k) .. '=' .. tostring(v) .. ' ' end
                 local want, t = '', make()
                 local k, v = next(t)
                 while k ~= nil do want = want .. str(k, v) t[k] = nil k, v = next(t, k) end
                 local a, b, c = '', '', ''
                 t = make() for k, v in pairs(t) do a = a .. str(k, v) t[k] = nil end
                 t = make() for k, v in __forin(t) do b = b .. str(k, v) t[k] = nil end
                 t = make() for k, v, extra in next, t do c = c .. str(k, v) t[k] = nil if extra ~= nil then return false end end
                 local n = 0
                 for i, v in ipairs(make()) do n = n + 1 if v ~= i * 3 then return false end end
                 return want ~= '' and a == want and b == want and c == want and n == 6",
            )
            .eval()
            .unwrap();
        assert!(r);
    }
}
