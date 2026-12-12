-- Control flow: each case appends to `out`, and run() returns the joined log.
local out = {}
local function log(...)
	local parts = {}
	for i = 1, arg.n do
		table.insert(parts, tostring(arg[i]))
	end
	table.insert(out, table.concat(parts, ","))
end

local function classify(n)
	if n < 0 then
		return "neg"
	elseif n == 0 then
		return "zero"
	elseif n < 10 and n ~= 5 then
		return "small"
	else
		return "big"
	end
end

local function loops()
	local i = 0
	while i < 5 do
		i = i + 1
		if i == 2 then
			log("two")
		elseif i == 4 then
			break
		end
	end
	log("while", i)
	local j = 10
	repeat
		local k = j * 2
		j = j - 3
	until j < 0
	log("repeat", j)
	for x = 10, 1, -3 do
		log("for", x)
	end
	for x = 1, 3 do
		for y = x, 3 do
			if y == 2 then
				break
			end
			log("xy", x, y)
		end
	end
	local t = {"a", "b", "c"}
	for idx, v in ipairs(t) do
		log("ipairs", idx, v)
	end
	local s = 0
	for _, v in {5, 6, 7} do
		s = s + v
	end
	log("forin", s)
	while true do
		s = s - 1
		if s < 15 then
			break
		end
	end
	log("true", s)
	local n = 0
	while n < 3 and not (n == 2) do
		n = n + 1
	end
	log("cond", n)
end

local function closures()
	local fns = {}
	for i = 1, 3 do
		local captured = i * 10
		fns[i] = function()
			captured = captured + 1
			return captured
		end
	end
	log("closures", fns[1](), fns[1](), fns[2](), fns[3]())
	local counter = 0
	local function bump(by)
		counter = counter + (by or 1)
		if counter < 5 then
			return bump(by)
		end
		return counter
	end
	log("bump", bump(), bump(2))
	local x = 1
	do
		local x = 2
		log("inner", x)
	end
	log("outer", x)
end

local function nested(a, b)
	if a then
		if b then
			return "ab"
		else
			return "a"
		end
	elseif b then
		return "b"
	end
	return "none"
end

function run()
	for _, n in ipairs({-1, 0, 3, 5, 12}) do
		log(classify(n))
	end
	loops()
	closures()
	log(nested(true, true), nested(true, false), nested(false, true), nested(false, false))
	return table.concat(out, ";")
end
