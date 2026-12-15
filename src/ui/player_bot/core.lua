-- The player bot's core (`--player-bot`), shared by its modes: the world
-- model (its own units, the enemy as seen, a threat map), the actions a
-- player's clicks give, the scheduler and the bot's own random numbers. A
-- mode (`skirmish.lua`) is run with this module as its `...` and gives the
-- scheduler its decision pass.
--
-- Fair play: it reads only what the interface shows the player (its own
-- units, other armies' units and radar blips as the map shows them under
-- fog of war, `__engine_sightings`; the economy bar; the build ghost's
-- colour, `__engine_placement`) and acts only through player commands (the
-- one engine extension there being build mode's click,
-- `__engine_build_click`). In a networked game its orders cross the
-- lockstep as a person's do.
--
-- It runs on the interface's thread, so a decision pass is spread over the
-- beats between passes: the pass is a coroutine that yields after each
-- small step (`Core.Step`), resumed once a beat.

local GameMain = import('/lua/ui/game/gamemain.lua')

local Core = {}

-- All seats (`--player-bot-seats all`): the army this copy of the core
-- plays (each seat loads its own, so all the state below is the seat's).
-- The engine acts as that army around each of its steps and runs it only
-- one beat in `__player_bot_step_scale`, so the step does that much more.
-- False: the interface's own army, run every beat by FAF's beat functions.
Core.seat = __player_bot_seat
Core.Name = Core.seat and string.format('player bot (army %d)', Core.seat) or 'player bot'

-- A decision pass every PASS_TICKS sim ticks (when the last is done).
Core.PASS_TICKS = 10
-- Work units (units looked at, cells, sightings) a beat's step may do.
Core.STEP_WORK = 40 * (Core.seat and __player_bot_step_scale or 1)
-- Ticks a unit given an order is left alone, while the order reaches the
-- sim and its snapshot shows it busy.
Core.ORDER_GRACE = 30
-- The threat map's cell (world units), and how long (ticks) what was seen
-- counts: fully at first, then less until it is forgotten.
Core.CELL = 32
Core.MOBILE_MEMORY = 900
Core.STRUCTURE_MEMORY = 300
Core.BLIP_MEMORY = 150

--------------------------------------------------------------------------
-- Random numbers: its own (seeded from `--player-bot-seed`), never the sim's.

local seed = math.floor(__player_bot_seed or 1) % 2147483646 + 1

-- Park-Miller: the product stays under 2^53, so it is exact in a double.
function Core.Rand()
    seed = math.mod(seed * 16807, 2147483647)
    return (seed - 1) / 2147483646
end

function Core.Pick(list)
    local n = table.getn(list)
    if n == 0 then return nil end
    return list[math.floor(Core.Rand() * n) + 1]
end

function Core.Dist2(ax, az, bx, bz)
    local dx, dz = ax - bx, az - bz
    return dx * dx + dz * dz
end

--------------------------------------------------------------------------
-- Blueprints.

local categoryCache = {}
-- Is blueprint `bpId` in category `name`? (Looked up once.)
function Core.Is(bpId, name)
    -- (A unit that died since it was surveyed has no blueprint: the pass
    -- can wait beats between its steps, longer with all seats.)
    if bpId == nil then return false end
    local byBp = categoryCache[bpId]
    if not byBp then
        byBp = {}
        categoryCache[bpId] = byBp
    end
    local v = byBp[name]
    if v == nil then
        local cat = categories[name]
        v = cat ~= nil and __blueprints[bpId] ~= nil and EntityCategoryContains(cat, bpId) or false
        byBp[name] = v
    end
    return v
end
local is = Core.Is

local buildableCache = {}
-- Can a `builderBp` build `bpId` (its Economy.BuildableCategory)?
function Core.CanBuild(builderBp, bpId)
    local key = builderBp .. '>' .. bpId
    local v = buildableCache[key]
    if v ~= nil then return v end
    v = false
    local bp = __blueprints[builderBp]
    local list = bp and bp.Economy and bp.Economy.BuildableCategory
    if list and __blueprints[bpId] then
        for _, expr in list do
            local ok, cat = pcall(ParseEntityCategory, expr)
            if ok and cat and EntityCategoryContains(cat, bpId) then
                v = true
                break
            end
        end
    end
    buildableCache[key] = v
    return v
end

function Core.FootprintRadius(bpId)
    local bp = __blueprints[bpId]
    local fp = bp and bp.Footprint or {}
    local physics = bp and bp.Physics or {}
    local sx = math.max(physics.SkirtSizeX or 0, fp.SizeX or 1)
    local sz = math.max(physics.SkirtSizeZ or 0, fp.SizeZ or 1)
    return math.max(sx, sz) / 2
end

-- What a unit is worth and how much it threatens, by blueprint (mass):
-- {value, land, air, antiAir}. Land threat: what fights on the ground
-- (direct or indirect fire, mobile or a defence); air: aircraft that hit
-- the ground; anti-air: what shoots at aircraft.
local worthCache = {}
function Core.Worth(bpId)
    if bpId == nil then return { value = 0, land = 0, air = 0, antiAir = 0 } end
    local w = worthCache[bpId]
    if w then return w end
    local bp = __blueprints[bpId]
    local mass = bp and bp.Economy and bp.Economy.BuildCostMass or 0
    w = { value = mass, land = 0, air = 0, antiAir = 0 }
    if is(bpId, 'COMMAND') then
        -- (A commander costs far more than it fights.)
        w.value = 2000
        w.land = 400
    elseif is(bpId, 'ENGINEER') or is(bpId, 'SCOUT') or is(bpId, 'ECONOMIC') or is(bpId, 'WALL') or is(bpId, 'TRANSPORTATION') then
        -- (No threat.)
    elseif is(bpId, 'AIR') and is(bpId, 'MOBILE') then
        if is(bpId, 'ANTIAIR') and not is(bpId, 'BOMBER') and not is(bpId, 'GROUNDATTACK') then
            w.antiAir = mass
        else
            w.air = mass
        end
    elseif is(bpId, 'ANTIAIR') then
        w.antiAir = mass
    elseif is(bpId, 'DIRECTFIRE') or is(bpId, 'INDIRECTFIRE') then
        w.land = mass
    end
    worthCache[bpId] = w
    return w
end

--------------------------------------------------------------------------
-- The bot's state.

Core.bot = {
    army = nil,
    prefix = nil,
    bps = {},
    home = nil,
    mapSize = nil,
    -- Enemy start spots: {index, name, x, z, seen (tick last looked at)}.
    enemies = {},
    -- Every mass deposit: {x, z}.
    deposits = nil,
    -- Builds ordered and not yet seen standing: {bp, x, z, builder, tick}.
    pending = {},
    -- Spots a build failed on or the ghost showed red, with the tick to try again.
    blocked = {},
    -- Units given orders: id -> tick the order was given.
    ordered = {},
    -- What it remembers of the enemy (see `Core.Remember`).
    memory = { units = {}, blips = {} },
    -- The threat map (see `Core.RebuildThreat`).
    threat = { cells = {}, totals = { land = 0, air = 0, antiAir = 0 } },
    passes = 0,
    errors = 0,
    commanderLost = nil,
    -- What it has done (the log's summary).
    stats = { builds = 0, failed = 0, ghostRed = 0, factoryOrders = 0, attacks = 0, retreats = 0, defences = 0, upgrades = 0, scouts = 0 },
    -- Its cost on the interface's thread (wall clock, seconds).
    cost = { beats = 0, sum = 0, max = 0, windowMax = 0, over1 = 0, slow = 0 },
}
local bot = Core.bot

local ROLES = {}
-- The blueprint of role `name`: the faction's ids (prefix + suffix), the
-- first one that exists. Roles are added by `Core.Roles`.
function Core.Roles(roles)
    for k, v in roles do ROLES[k] = v end
end

function Core.Role(name)
    local id = bot.bps[name]
    if id == nil then
        id = false
        for _, suffix in ROLES[name] or {} do
            local candidate = bot.prefix .. suffix
            if __blueprints[candidate] then
                id = candidate
                break
            end
        end
        bot.bps[name] = id
    end
    return id or nil
end

-- The game it plays: its army, faction, home and enemies' start spots.
function Core.SetUp()
    local army = GetFocusArmy()
    if not army or army < 1 then return false end
    if Core.seat and army ~= Core.seat then return false end
    local avatars = GetArmyAvatars()
    local acu = avatars and avatars[1]
    if not acu then return false end
    bot.army = army
    bot.prefix = string.sub(acu:GetUnitId(), 1, 2)
    local p = acu:GetPosition()
    bot.home = { p[1], p[3] }

    local scenario = SessionGetScenarioInfo()
    local size = scenario and scenario.size or { 1024, 1024 }
    bot.mapSize = { size[1] or 1024, size[2] or 1024 }
    local ok, starts = pcall(function() return import('/lua/ui/maputil.lua').GetStartPositions(scenario) end)
    local armies = GetArmiesTable().armiesTable
    for index, a in armies do
        if index ~= army and not a.civilian and IsEnemy(army, index) then
            local at = ok and starts and starts[a.name]
            if at then
                table.insert(bot.enemies, { index = index, name = a.name, x = at[1], z = at[2], seen = -100000 })
            end
        end
    end
    -- Every mass deposit on the map (the player sees them all).
    local w, h = bot.mapSize[1], bot.mapSize[2]
    bot.deposits = {}
    for _, d in GetDepositsAroundPoint(w / 2, h / 2, math.sqrt(w * w + h * h), 1) or {} do
        table.insert(bot.deposits, { x = (d.X1 + d.X2) / 2 + 0.5, z = (d.Z1 + d.Z2) / 2 + 0.5 })
    end
    LOG(string.format(Core.Name .. ': army %d (%s) at %.0f, %.0f; %d enemies, %d mass deposits', army, bot.prefix, bot.home[1], bot.home[2], table.getn(bot.enemies), table.getn(bot.deposits)))
    return true
end

--------------------------------------------------------------------------
-- The scheduler.

-- Inside a pass: count `work` done and, past the step's share, yield
-- until the next beat.
local stepWork = 0
function Core.Step(work)
    stepWork = stepWork + (work or Core.STEP_WORK)
    if stepWork >= Core.STEP_WORK then
        stepWork = 0
        coroutine.yield()
    end
end

local passFn = nil
local running = nil
local nextPass = 0

local function finishBeat(started)
    local c = bot.cost
    local dt = GetSystemTime() - started
    c.beats = c.beats + 1
    c.sum = c.sum + dt
    if dt > c.max then c.max = dt end
    if dt > c.windowMax then c.windowMax = dt end
    if dt > 0.001 then c.over1 = c.over1 + 1 end
    if dt > 0.004 then
        c.slow = c.slow + 1
        if c.slow <= 20 then LOG(string.format(Core.Name .. ': slow beat %.3f ms in %s', dt * 1000, bot.stage or '?')) end
    end
end

local function onBeat()
    local started = GetSystemTime()
    local tick = GameTick()
    if SessionIsGameOver() then
        if not bot.over then
            bot.over = true
            if bot.onGameOver then pcall(bot.onGameOver, tick) end
        end
        return
    end
    if not bot.army then
        if tick < nextPass then return end
        nextPass = tick + Core.PASS_TICKS
        local ok, ready = pcall(Core.SetUp)
        if not ok then
            WARN(Core.Name .. ': set up failed: ' .. tostring(ready))
            if Core.seat then
                __player_bot_seats[Core.seat] = nil
            else
                GameMain.RemoveBeatFunction(onBeat)
            end
            return
        end
        if not ready then return end
    end
    if not running and tick >= nextPass then
        nextPass = tick + Core.PASS_TICKS
        stepWork = 0
        running = coroutine.create(passFn)
        bot.passTick = tick
    end
    if running then
        local ok, err = coroutine.resume(running, tick)
        if not ok then
            bot.errors = bot.errors + 1
            if bot.errors <= 5 then WARN(Core.Name .. ': ' .. tostring(err)) end
            running = nil
        elseif coroutine.status(running) == 'dead' then
            running = nil
        end
    end
    finishBeat(started)
end

-- Runs `pass(tick)` as the bot's decision pass, every PASS_TICKS ticks,
-- spread over beats by `Core.Step`.
function Core.Run(pass)
    passFn = pass
    if Core.seat then
        -- (Run by the engine, acting as the seat's army; both tables are
        -- the engine's.)
        __player_bot_seats[Core.seat] = onBeat
        __player_bot_states[Core.seat] = bot
        return
    end
    GameMain.AddBeatFunction(onBeat)
    -- For scripts and tests: what it has done.
    __player_bot = bot
end

--------------------------------------------------------------------------
-- Its own units.

-- The army's units, sorted into what the bot does with them. Read as a
-- player's select-all would: select every unit, read the selection, then
-- put the player's selection back; sorted a step's share at a time.
function Core.Survey()
    local before = GetSelectedUnits()
    UISelectionByCategory('ALLUNITS', false, false, false, false)
    local all = GetSelectedUnits() or {}
    SelectUnits(before)
    Core.Step(10)

    local s = { acu = nil, engineers = {}, factories = {}, mexes = {}, structures = {}, army = {}, scouts = {}, counts = {}, armyValue = 0, total = 0 }
    local function count(name) s.counts[name] = (s.counts[name] or 0) + 1 end
    for _, u in all do
        if not u:IsDead() then
            s.total = s.total + 1
            local id = u:GetUnitId()
            local done = u:GetFractionComplete() >= 1
            if is(id, 'STRUCTURE') then
                local p = u:GetPosition()
                table.insert(s.structures, { x = p[1], z = p[3], r = Core.FootprintRadius(id), bp = id })
                if is(id, 'MASSEXTRACTION') then
                    count('mex')
                    if done then table.insert(s.mexes, u) end
                end
                if is(id, 'ENERGYPRODUCTION') then count('pgen') end
                if is(id, 'FACTORY') then
                    if is(id, 'LAND') then count('landFactory') end
                    if is(id, 'AIR') then count('airFactory') end
                    if is(id, 'TECH2') or is(id, 'TECH3') then count('factory2') end
                    if done then table.insert(s.factories, u) end
                end
            elseif done then
                if is(id, 'COMMAND') then
                    s.acu = u
                elseif is(id, 'ENGINEER') and not is(id, 'POD') then
                    table.insert(s.engineers, u)
                elseif is(id, 'SCOUT') then
                    table.insert(s.scouts, u)
                elseif is(id, 'MOBILE') and (is(id, 'LAND') or is(id, 'AIR')) then
                    table.insert(s.army, u)
                    if is(id, 'ANTIAIR') then count('antiAir') end
                    if is(id, 'AIR') then count('air') end
                    s.armyValue = s.armyValue + Core.Worth(id).value
                end
            end
        end
        Core.Step(1)
    end
    return s
end

-- Has unit `u` nothing to do (and no order of ours on its way)?
function Core.Idle(u, tick)
    local at = bot.ordered[u:GetEntityId()]
    if at and tick - at < Core.ORDER_GRACE then return false end
    return u:IsIdle()
end

function Core.Ordered(u, tick) bot.ordered[u:GetEntityId()] = tick end

function Core.Economy()
    local e = GetEconomyTotals()
    local function ratio(kind)
        local max = e.maxStorage[kind]
        return max > 0 and e.stored[kind] / max or 0
    end
    return {
        massRatio = ratio('MASS'),
        energyRatio = ratio('ENERGY'),
        mass = e.stored.MASS,
        energy = e.stored.ENERGY,
        -- A second's (the totals are a tick's).
        massIncome = e.income.MASS * 10,
        energyIncome = e.income.ENERGY * 10,
        -- What the economy bar shows asked for a second.
        massUse = e.lastUseRequested.MASS * 10,
        energyUse = e.lastUseRequested.ENERGY * 10,
    }
end

--------------------------------------------------------------------------
-- The enemy: what it has seen, where and when, and the threat map.

-- Updates the memory from what the map shows now: each enemy unit seen
-- (or a structure as remembered) by id, with where and when; blips by
-- where and when. Then forgets what is too old: a mobile unit after
-- MOBILE_MEMORY ticks, a structure the map no longer shows after
-- STRUCTURE_MEMORY (the map keeps showing one until its spot is seen
-- without it), a blip after BLIP_MEMORY.
function Core.Remember(tick)
    local mem = bot.memory
    local sightings = __engine_sightings()
    Core.Step(10)
    local blips = {}
    for _, b in mem.blips do
        if tick - b.tick < Core.BLIP_MEMORY then table.insert(blips, b) end
    end
    for _, v in sightings do
        if v.sighting == 'blip' then
            table.insert(blips, { x = v.x, z = v.z, tick = tick })
        elseif v.army and IsEnemy(bot.army, v.army) then
            local m = mem.units[v.id]
            if not m then
                m = { id = v.id, bp = v.bp, army = v.army, first = tick }
                m.structure = is(v.bp, 'STRUCTURE')
                m.worth = Core.Worth(v.bp)
                mem.units[v.id] = m
            end
            m.x, m.z, m.tick = v.x, v.z, tick
            m.now = v.sighting == 'seen'
        end
        Core.Step(1)
    end
    mem.blips = blips
    local keep = {}
    local n = 0
    for id, m in mem.units do
        local age = tick - m.tick
        if age < (m.structure and Core.STRUCTURE_MEMORY or Core.MOBILE_MEMORY) then
            keep[id] = m
        end
        n = n + 1
        if math.mod(n, Core.STEP_WORK) == 0 then Core.Step() end
    end
    mem.units = keep
end

local function cellKey(x, z)
    return math.floor(x / Core.CELL) * 4096 + math.floor(z / Core.CELL)
end
Core.CellKey = cellKey

-- Rebuilds the threat map from the memory, a step's share at a time (the
-- old map serves until the new one is done): per cell, the land, air and
-- anti-air threat and the structures' value, each weighted by how recently
-- it was seen (1 when seen now, falling to 0 as it is forgotten). Blips
-- count as a little land threat.
function Core.RebuildThreat(tick)
    local cells = {}
    local totals = { land = 0, air = 0, antiAir = 0, value = 0 }
    local function cell(x, z)
        local k = cellKey(x, z)
        local c = cells[k]
        if not c then
            c = { land = 0, air = 0, antiAir = 0, value = 0, mex = 0, x = (math.floor(x / Core.CELL) + 0.5) * Core.CELL, z = (math.floor(z / Core.CELL) + 0.5) * Core.CELL }
            cells[k] = c
        end
        return c
    end
    local n = 0
    for _, m in bot.memory.units do
        local age = tick - m.tick
        local weight = 1 - age / (m.structure and (Core.STRUCTURE_MEMORY * 4) or Core.MOBILE_MEMORY)
        if m.structure then weight = 1 end
        if weight > 0 then
            local c = cell(m.x, m.z)
            local w = m.worth
            c.land = c.land + w.land * weight
            c.air = c.air + w.air * weight
            c.antiAir = c.antiAir + w.antiAir * weight
            totals.land = totals.land + w.land * weight
            totals.air = totals.air + w.air * weight
            totals.antiAir = totals.antiAir + w.antiAir * weight
            if m.structure then
                c.value = c.value + w.value
                totals.value = totals.value + w.value
                if is(m.bp, 'MASSEXTRACTION') then c.mex = c.mex + 1 end
            end
        end
        n = n + 1
        if math.mod(n, Core.STEP_WORK) == 0 then Core.Step() end
    end
    for _, b in bot.memory.blips do
        local weight = 1 - (tick - b.tick) / Core.BLIP_MEMORY
        local c = cell(b.x, b.z)
        c.land = c.land + 30 * weight
        Core.Step(1)
    end
    bot.threat = { cells = cells, totals = totals, tick = tick }
end

-- The threat about `x, z` within `radius` (world units): the summed cells
-- whose centres are in range.
function Core.ThreatAt(x, z, radius)
    local t = { land = 0, air = 0, antiAir = 0, value = 0 }
    local r = math.ceil(radius / Core.CELL)
    local cx, cz = math.floor(x / Core.CELL), math.floor(z / Core.CELL)
    local cells = bot.threat.cells
    for i = cx - r, cx + r do
        for j = cz - r, cz + r do
            local c = cells[i * 4096 + j]
            if c and Core.Dist2(c.x, c.z, x, z) <= (radius + Core.CELL * 0.71) * (radius + Core.CELL * 0.71) then
                t.land = t.land + c.land
                t.air = t.air + c.air
                t.antiAir = t.antiAir + c.antiAir
                t.value = t.value + c.value
            end
        end
    end
    return t
end

--------------------------------------------------------------------------
-- Building.

function Core.IsBlocked(x, z, tick)
    for _, b in bot.blocked do
        if b.expires > tick and Core.Dist2(b.x, b.z, x, z) < 4 then return true end
    end
    return false
end

function Core.Block(x, z, tick, ticks)
    table.insert(bot.blocked, { x = x, z = z, expires = tick + ticks })
end

-- Builds ordered and not standing yet: done when a structure stands there,
-- failed (its spot blocked a while) when the builder gave up without one.
function Core.SettlePending(s, tick)
    local keep = {}
    for _, p in bot.pending do
        local standing = false
        for _, st in s.structures do
            if Core.Dist2(st.x, st.z, p.x, p.z) < 4 then
                standing = true
                break
            end
        end
        local builder = GetUnitById(p.builder)
        local gaveUp = builder == nil or (tick - p.tick > Core.ORDER_GRACE and builder:IsIdle())
        if standing then
            -- (Done.)
        elseif gaveUp or tick - p.tick > 1200 then
            Core.Block(p.x, p.z, tick, 3000)
            bot.stats.failed = bot.stats.failed + 1
            if bot.stats.failed <= 10 then LOG(string.format(Core.Name .. ": %s at %.1f, %.1f not built (%s)", p.bp, p.x, p.z, builder and "builder idle" or "builder lost")) end
        else
            table.insert(keep, p)
        end
        Core.Step(1)
    end
    bot.pending = keep
    local blocked = {}
    for _, b in bot.blocked do
        if b.expires > tick then table.insert(blocked, b) end
    end
    bot.blocked = blocked
end

function Core.PendingOf(bpId)
    local n = 0
    for _, p in bot.pending do
        if p.bp == bpId then n = n + 1 end
    end
    return n
end

-- The build ghost's colour for `bpId` at `x, z`, as last seen: true green,
-- false red, nil not looked at yet (it is now: the answer comes with a
-- later beat). Green answers are good for a few seconds, red for longer.
local ghostSeen = {}
function Core.Ghost(bpId, x, z, tick)
    local key = bpId .. '@' .. x .. ',' .. z
    local seen = ghostSeen[key]
    if seen and tick - seen.tick < (seen.ok and 50 or 600) then return seen.ok end
    local ok = __engine_placement(bpId, { x, 0, z })
    if ok ~= nil then
        ghostSeen[key] = { ok = ok, tick = tick }
        if not ok then bot.stats.ghostRed = bot.stats.ghostRed + 1 end
    end
    return ok
end

-- Forgets ghost answers too old to use (now and then).
function Core.ForgetGhosts(tick)
    local keep = {}
    for k, v in ghostSeen do
        if tick - v.tick < 600 then keep[k] = v end
    end
    ghostSeen = keep
end

-- The free mass deposit nearest (x, z) within `range`, whose ghost isn't
-- red; nil while the ghost is being looked at.
function Core.FreeDeposit(s, bpId, x, z, range, tick)
    local candidates = {}
    for _, d in bot.deposits do
        local dd = Core.Dist2(d.x, d.z, x, z)
        if dd < range * range and not Core.IsBlocked(d.x, d.z, tick) then
            local taken = false
            for _, st in s.structures do
                if Core.Dist2(st.x, st.z, d.x, d.z) < 4 then taken = true break end
            end
            if not taken then
                for _, p in bot.pending do
                    if Core.Dist2(p.x, p.z, d.x, d.z) < 4 then taken = true break end
                end
            end
            if not taken then table.insert(candidates, { d = d, dd = dd }) end
        end
    end
    table.sort(candidates, function(a, b) return a.dd < b.dd end)
    for i, c in candidates do
        if i > 3 then break end
        local ok = Core.Ghost(bpId, c.d.x, c.d.z, tick)
        if ok then return c.d end
        if ok == nil then return nil end
    end
    return nil
end

-- A free spot near home for `bpId`: clear of every structure (and those on
-- their way) by its skirt and a lane, and of the deposits, whose ghost is
-- green. Nil while the ghosts of the first few such spots are looked at
-- (the spots are tried in the same order until one is built on, so the
-- next pass reads the answers).
local spotTurn = {}
function Core.FreeSpot(s, bpId, tick)
    local r = Core.FootprintRadius(bpId)
    local lane = is(bpId, 'FACTORY') and 4 or 1
    local hx, hz = bot.home[1], bot.home[2]
    local w, h = bot.mapSize[1], bot.mapSize[2]
    local turn = spotTurn[bpId]
    if not turn then
        turn = Core.Rand() * 6.2832
        spotTurn[bpId] = turn
    end
    local asked = 0
    for ring = 1, 12 do
        local radius = 8 + ring * 5
        local steps = 6 + ring * 2
        for i = 1, steps do
            local a = turn + i * 6.2832 / steps
            local x = math.floor(hx + math.cos(a) * radius) + 0.5
            local z = math.floor(hz + math.sin(a) * radius) + 0.5
            local ok = x > 8 and z > 8 and x < w - 8 and z < h - 8 and not Core.IsBlocked(x, z, tick)
            if ok then
                for _, st in s.structures do
                    local need = r + st.r + lane
                    if math.abs(st.x - x) < need and math.abs(st.z - z) < need then ok = false break end
                end
            end
            if ok then
                for _, p in bot.pending do
                    local need = r + Core.FootprintRadius(p.bp) + lane
                    if math.abs(p.x - x) < need and math.abs(p.z - z) < need then ok = false break end
                end
            end
            if ok then
                for _, d in bot.deposits do
                    if Core.Dist2(d.x, d.z, x, z) < (r + 3) * (r + 3) then ok = false break end
                end
            end
            if ok then
                local green = Core.Ghost(bpId, x, z, tick)
                if green then return x, z end
                if green == nil then
                    asked = asked + 1
                    if asked >= 4 then return nil end
                end
            end
        end
    end
    return nil
end

-- Build mode's click: `u` builds `bpId` at `x, z`.
function Core.BuildAt(u, bpId, x, z, tick)
    spotTurn[bpId] = nil
    __engine_build_click({ u }, bpId, { x, 0, z }, true)
    table.insert(bot.pending, { bp = bpId, x = x, z = z, builder = u:GetEntityId(), tick = tick })
    Core.Ordered(u, tick)
    bot.stats.builds = bot.stats.builds + 1
end

--------------------------------------------------------------------------
-- Orders.

function Core.Move(units, x, z, tick)
    IssueUnitCommand(units, 'UNITCOMMAND_Move', { x, 0, z }, true)
    for _, u in units do Core.Ordered(u, tick) end
end

function Core.AttackMove(units, x, z, tick)
    IssueUnitCommand(units, 'UNITCOMMAND_AggressiveMove', { x, 0, z }, true)
    for _, u in units do Core.Ordered(u, tick) end
end

-- Drops the orders map's old entries (now and then).
function Core.ForgetOrders(tick)
    local recent = {}
    for id, at in bot.ordered do
        if tick - at < Core.ORDER_GRACE then recent[id] = at end
    end
    bot.ordered = recent
end

-- The cost line for the log, and the window's worst beat reset.
function Core.CostLine()
    local c = bot.cost
    local line = string.format('beats %d mean %.3f ms max %.3f ms (last window %.3f ms), over 1 ms %d, over 4 ms %d', c.beats, c.beats > 0 and c.sum / c.beats * 1000 or 0, c.max * 1000, c.windowMax * 1000, c.over1, c.slow)
    c.windowMax = 0
    return line
end

return Core
