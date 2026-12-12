-- Expressions: and/or values, comparisons as values, tables, calls.
local function pick(a, b, c)
	local x = a and b or c
	local y = a or b and c
	local z = (a or b) and c
	local w = not a
	local v = a == b
	local u = a ~= nil and b
	return x, y, z, w, v, u
end

local function swap(a, b)
	a, b = b, a
	return a, b
end

local function multi()
	return 1, 2, 3
end

local function count(...)
	return arg.n
end

local Obj = {name = "obj"}
function Obj:greet(who)
	return self.name .. " greets " .. who
end

local function concat(t)
	local s = ""
	for i, v in ipairs(t) do
		s = s .. "[" .. tostring(v) .. "]"
	end
	return s
end

function run()
	local r = {}
	local function add(...)
		for i = 1, arg.n do
			table.insert(r, tostring(arg[i]))
		end
	end
	add(pick(1, 2, 3))
	add(pick(false, nil, 3))
	add(pick(nil, 2, false))
	add(swap("x", "y"))
	add(count(multi()), count((multi())), count(multi(), multi()))
	local big = {}
	for i = 1, 40 do
		big[i] = i
	end
	local lit = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, multi()}
	add(table.getn and 0 or 0, lit[35], lit[38], lit[39])
	local mixed = {"p", key = "k", ["with space"] = 1, [10] = "ten", multi()}
	add(mixed[1], mixed.key, mixed["with space"], mixed[10], mixed[2], mixed[4])
	add(Obj:greet("you"))
	add(concat({1.5, -2, 0.1, 1e10, "q\"uote\n"}))
	local x = nil
	x = x or 5
	add(x, -x, 2 ^ 3 == 8 and "pow" or "xor")
	local a, b, c = multi()
	add(a + b * c, (a + b) * c, a - -b, c / 2)
	local t = {}
	t.a, t.b = 1, 2
	add(t.a, t.b, 5 > a, a >= 1, "s" .. 1 .. 2)
	return table.concat(r, ",")
end
