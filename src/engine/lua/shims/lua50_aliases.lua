-- Lua 5.0 standard library names FAF still uses, mapped onto Luau equivalents.
-- The game's Lua version string (FAF's `engine/Library.lua` documents it);
-- mods read it to tell the game from other hosts of their files (BrewLAN's
-- blueprint hook takes its documentation-export path when it differs).
_VERSION = "Lua 5.0.1"
math.mod = math.mod or math.fmod
math.pow = math.pow or function(a, b) return a ^ b end
string.gfind = string.gfind or string.gmatch
-- Moho's global power function (probed: `__pow(2, 3)` = 8); its `^` is XOR,
-- see lua_translation/bitwise.rs. This file is plain Luau, so `^` is power.
__pow = function(a, b) return a ^ b end
-- Lua 5.0's table of loaded libraries (probed: a table in both VMs; its
-- contents weren't).
_LOADED = _LOADED or { _G = _G, string = string, table = table, math = math, coroutine = coroutine, debug = debug }

-- `string.gsub` with a function: only a string result replaces the match;
-- nil, false or a number deletes it (probed: `gsub('abc', 'b', f)` is "ac"
-- for f returning nil, false or 7). Luau keeps the match for nil / false
-- and inserts a number.
local sgsub, stype = string.gsub, type
function string.gsub(s, pattern, repl, n)
    if stype(repl) == "function" then
        local f = repl
        repl = function(...)
            local r = f(...)
            if stype(r) == "string" then
                return r
            end
            return ""
        end
    end
    return sgsub(s, pattern, repl, n)
end

-- Lua 5.0 generic-for over a table uses `next` (see lua_translation/forin.rs).
local next, type = next, type
local empty = {}
function __forin(t)
    if type(t) == "table" then
        return next, t
    end
    -- Iterating nil is an empty loop in moho's Lua (FAF relies on it, e.g.
    -- `for _, v in bp.Weapon do` for weaponless engineers in Unit.lua).
    if t == nil then
        return next, empty
    end
    return t
end

-- Lua 5.0's `ipairs` is its own generator (`luaB_ipairs`): with no second
-- argument it returns itself, the table and 0; with one it steps, returning
-- `i + 1, t[i + 1]` (raw), or nothing at a nil. The global stays Luau's
-- builtin (fast `ipairs(t)` loops); lua_translation/ipairs50.rs points the
-- places that use `ipairs` as a value (`for _, v in ipairs, t do`, `local f =
-- ipairs`) here instead.
do
    local select, tonumber, type, rawget, error, floor, ceil = select, tonumber, type, rawget, error, math.floor, math.ceil
    function __ipairs50(...)
        local t, i = ...
        if select("#", ...) < 2 then
            return __ipairs50, t, 0
        end
        local n = (tonumber(i) or 0) + 1
        if type(t) ~= "table" then
            error("bad argument #1 to `ipairs' (table expected, got " .. type(t) .. ")", 2)
        end
        local v = rawget(t, n >= 0 and floor(n) or ceil(n))
        if v == nil then
            return
        end
        return n, v
    end
end

-- Lua 5.0 `unpack` takes its length from `table.getn`, which honours an `n`
-- field: `unpack(arg)` passes every vararg, nils included. Luau's stops at
-- `#t`, which a nil hole can cut short (FAF's UIFactory passes `nil, nil,
-- ..., prefID` through `unpack(arg)`; the window lost its pref ID).
local tunpack, rawget, ttype = table.unpack or unpack, rawget, type
function unpack(t, i, j)
    if j == nil and ttype(t) == "table" then
        local n = rawget(t, "n")
        if ttype(n) == "number" then
            return tunpack(t, i or 1, n)
        end
    end
    return tunpack(t, i or 1, j)
end

-- Moho's bitwise operators (see lua_translation/bitwise.rs, which rewrites
-- `a | b` to `__bit_or(a, b)` and so on). Like moho's arithmetic opcodes,
-- numbers (and numeric strings) go to `bit32`; anything else calls the first
-- operand's metamethod, else the second's, else errors. The event names are
-- LuaPlus_1081.dll's metamethod table: `__band`, `__bor`, `__bshl`, `__bshr`,
-- and `__pow` for `^` (moho's XOR, which has no opcode of its own). Moho has
-- no unary `~` opcode, so `__bnot` is Lua 5.3's name. 4z0t's UMT pipes query
-- tables with `__bor` (`Fun.enumerate(t) | Fun.where(f)`).
do
    local band, bor, bxor, lshift, rshift, bnot = bit32.band, bit32.bor, bit32.bxor, bit32.lshift, bit32.rshift, bit32.bnot
    local type, tonumber, getmetatable, error = type, tonumber, getmetatable, error

    local function metamethod(v, event)
        local mt = getmetatable(v)
        return type(mt) == "table" and mt[event] or nil
    end

    local function slow(a, b, event, op)
        if tonumber(a) ~= nil and tonumber(b) ~= nil then
            return op(a, b)
        end
        local h = metamethod(a, event) or metamethod(b, event)
        if h ~= nil then
            return (h(a, b))
        end
        -- Lua 5.0's `luaG_aritherror` wording, naming the non-number operand.
        local bad = tonumber(a) == nil and a or b
        error("attempt to perform arithmetic on a " .. type(bad) .. " value", 3)
    end

    function __bit_and(a, b)
        if type(a) == "number" and type(b) == "number" then return band(a, b) end
        return slow(a, b, "__band", band)
    end
    function __bit_or(a, b)
        if type(a) == "number" and type(b) == "number" then return bor(a, b) end
        return slow(a, b, "__bor", bor)
    end
    function __bit_xor(a, b)
        if type(a) == "number" and type(b) == "number" then return bxor(a, b) end
        return slow(a, b, "__pow", bxor)
    end
    function __bit_shl(a, b)
        if type(a) == "number" and type(b) == "number" then return lshift(a, b) end
        return slow(a, b, "__bshl", lshift)
    end
    function __bit_shr(a, b)
        if type(a) == "number" and type(b) == "number" then return rshift(a, b) end
        return slow(a, b, "__bshr", rshift)
    end
    function __bit_not(a)
        if type(a) == "number" then return bnot(a) end
        return slow(a, a, "__bnot", function(x) return bnot(x) end)
    end
end
