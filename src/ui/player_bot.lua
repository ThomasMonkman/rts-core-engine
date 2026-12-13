-- The player bot (`--player-bot`): plays the focus army as a person at the
-- keyboard would, from the interface's Lua state. It sees what the
-- interface sees (its own units, the map, the score board) and acts only
-- through what a player's clicks give: selections, factory queues, move /
-- attack-move orders, and build mode's click on the ground
-- (`__engine_build_click`, the one engine extension it uses). Every order is
-- a player command, so in a networked game it crosses the lockstep like a
-- person's, and a replay records it.
--
-- Plan: the commander and engineers build extractors on the nearest free
-- deposits, power generators as energy runs short and factories as mass
-- allows; factories make engineers, then land units (an air factory and a
-- tech 2 land factory later); idle army units gather at home and go in
-- waves to attack-move the enemy start positions.
--
-- Its random choices come from its own generator, seeded by the engine from
-- `--player-bot-seed` (`__player_bot_seed`), never from the sim's.

local GameMain = import('/lua/ui/game/gamemain.lua')

-- A decision pass every PASS_TICKS sim ticks, giving at most MAX_ORDERS
-- orders (a quick player's pace), so it stays cheap.
local PASS_TICKS = 10
local MAX_ORDERS = 6
-- Ticks a builder given an order is left alone, while the order reaches the
-- sim and its snapshot shows it busy.
local ORDER_GRACE = 30
-- Engineers kept, by land factories.
local ENGINEERS_BASE, ENGINEERS_PER_FACTORY, ENGINEERS_MAX = 3, 2, 12
-- The first wave's size and how much each wave grows.
local WAVE_FIRST, WAVE_GROWTH, WAVE_MAX = 6, 2, 24
-- How far from home idle army units count as home.
local HOME_RADIUS = 60

local seed = math.floor(__player_bot_seed or 1) % 2147483646 + 1

-- Park-Miller: the product stays under 2^53, so it is exact in a double.
local function rand()
    seed = math.mod(seed * 16807, 2147483647)
    return (seed - 1) / 2147483646
end

local function pick(list)
    local n = table.getn(list)
    if n == 0 then return nil end
    return list[math.floor(rand() * n) + 1]
end

local function dist2(ax, az, bx, bz)
    local dx, dz = ax - bx, az - bz
    return dx * dx + dz * dz
end

-- Blueprint categories, looked up once per blueprint.
local categoryCache = {}
local function is(bpId, name)
    local byBp = categoryCache[bpId]
    if not byBp then
        byBp = {}
        categoryCache[bpId] = byBp
    end
    local v = byBp[name]
    if v == nil then
        local cat = categories[name]
        v = cat ~= nil and EntityCategoryContains(cat, bpId) or false
        byBp[name] = v
    end
    return v
end

-- Can a `builderBp` build `bpId` (its Economy.BuildableCategory)?
local buildableCache = {}
local function canBuild(builderBp, bpId)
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

-- What it builds, by role: the faction's blueprint ids (prefix + suffix),
-- the first one that exists.
local ROLES = {
    mex = { 'b1103' },
    mex2 = { 'b1202' },
    pgen = { 'b1101' },
    landFactory = { 'b0101' },
    airFactory = { 'b0102' },
    landFactory2 = { 'b0201' },
    engineer = { 'l0105' },
    tank = { 'l0201', 'l0107' },
    artillery = { 'l0103' },
    antiAir = { 'l0104' },
    tank2 = { 'l0202' },
    interceptor = { 'a0102' },
    bomber = { 'a0103' },
}

local bot = {
    army = nil,
    prefix = nil,
    bps = {},
    home = nil,
    enemies = {},
    deposits = nil,
    -- Builds ordered and not yet seen standing: {bp, x, z, builder, tick}.
    pending = {},
    -- Spots a build failed on, with the tick to try again.
    blocked = {},
    -- Units given orders: id -> tick the order was given.
    ordered = {},
    waveSize = WAVE_FIRST,
    waves = 0,
    nextPass = 0,
    passes = 0,
    errors = 0,
    -- What it has done (the log's summary).
    stats = { builds = 0, failed = 0, factoryOrders = 0, attacks = 0, upgrades = 0 },
}

local function role(name)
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

local function footprintRadius(bpId)
    local bp = __blueprints[bpId]
    local fp = bp and bp.Footprint or {}
    local physics = bp and bp.Physics or {}
    local sx = math.max(physics.SkirtSizeX or 0, fp.SizeX or 1)
    local sz = math.max(physics.SkirtSizeZ or 0, fp.SizeZ or 1)
    return math.max(sx, sz) / 2
end

-- The game it plays: its army, faction, home and enemies' start spots.
local function setUp()
    local army = GetFocusArmy()
    if not army or army < 1 then return false end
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
                table.insert(bot.enemies, { index = index, name = a.name, x = at[1], z = at[2] })
            end
        end
    end
    -- Every mass deposit on the map (the player sees them all).
    local w, h = bot.mapSize[1], bot.mapSize[2]
    bot.deposits = {}
    for _, d in GetDepositsAroundPoint(w / 2, h / 2, math.sqrt(w * w + h * h), 1) or {} do
        table.insert(bot.deposits, { x = (d.X1 + d.X2) / 2 + 0.5, z = (d.Z1 + d.Z2) / 2 + 0.5 })
    end
    LOG(string.format('player bot: army %d (%s) at %.0f, %.0f; %d enemies, %d mass deposits', army, bot.prefix, bot.home[1], bot.home[2], table.getn(bot.enemies), table.getn(bot.deposits)))
    return true
end

-- The army's units, sorted into what the bot does with them. Read as a
-- player's select-all would: select every unit, read the selection, then
-- put the player's selection back.
local function survey()
    local before = GetSelectedUnits()
    UISelectionByCategory('ALLUNITS', false, false, false, false)
    local all = GetSelectedUnits() or {}
    SelectUnits(before)

    local s = { acu = nil, engineers = {}, factories = {}, mexes = {}, structures = {}, army = {}, counts = {} }
    local function count(name) s.counts[name] = (s.counts[name] or 0) + 1 end
    for _, u in all do
        if not u:IsDead() then
            local id = u:GetUnitId()
            local done = u:GetFractionComplete() >= 1
            if is(id, 'STRUCTURE') then
                local p = u:GetPosition()
                table.insert(s.structures, { x = p[1], z = p[3], r = footprintRadius(id), bp = id })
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
                elseif is(id, 'MOBILE') and (is(id, 'LAND') or is(id, 'AIR')) and not is(id, 'SCOUT') then
                    table.insert(s.army, u)
                end
            end
        end
    end
    return s
end

-- Has unit `u` nothing to do (and no order of ours on its way)?
local function idle(u, tick)
    local at = bot.ordered[u:GetEntityId()]
    if at and tick - at < ORDER_GRACE then return false end
    return u:IsIdle()
end

local function ordered(u, tick) bot.ordered[u:GetEntityId()] = tick end

local function isBlocked(x, z, tick)
    for _, b in bot.blocked do
        if b.expires > tick and dist2(b.x, b.z, x, z) < 4 then return true end
    end
    return false
end

-- Builds ordered and not standing yet: done when a structure stands there,
-- failed (its spot blocked a while) when the builder gave up without one.
local function settlePending(s, tick)
    local keep = {}
    for _, p in bot.pending do
        local standing = false
        for _, st in s.structures do
            if dist2(st.x, st.z, p.x, p.z) < 4 then
                standing = true
                break
            end
        end
        local builder = GetUnitById(p.builder)
        local gaveUp = builder == nil or (tick - p.tick > ORDER_GRACE and builder:IsIdle())
        if standing then
            -- (Done.)
        elseif gaveUp or tick - p.tick > 1200 then
            table.insert(bot.blocked, { x = p.x, z = p.z, expires = tick + 3000 })
            bot.stats.failed = bot.stats.failed + 1
            if bot.stats.failed <= 10 then LOG(string.format("player bot: %s at %.1f, %.1f not built (%s)", p.bp, p.x, p.z, builder and "builder idle" or "builder lost")) end
        else
            table.insert(keep, p)
        end
    end
    bot.pending = keep
    local blocked = {}
    for _, b in bot.blocked do
        if b.expires > tick then table.insert(blocked, b) end
    end
    bot.blocked = blocked
end

local function pendingOf(bpId)
    local n = 0
    for _, p in bot.pending do
        if p.bp == bpId then n = n + 1 end
    end
    return n
end

-- The free mass deposit nearest (x, z) within `range`.
local function freeDeposit(s, x, z, range, tick)
    local best, bestD = nil, range * range
    for _, d in bot.deposits do
        local dd = dist2(d.x, d.z, x, z)
        if dd < bestD and not isBlocked(d.x, d.z, tick) then
            local taken = false
            for _, st in s.structures do
                if dist2(st.x, st.z, d.x, d.z) < 4 then taken = true break end
            end
            if not taken then
                for _, p in bot.pending do
                    if dist2(p.x, p.z, d.x, d.z) < 4 then taken = true break end
                end
            end
            if not taken then best, bestD = d, dd end
        end
    end
    return best
end

-- A free spot near home for `bpId`: clear of every structure (and those on
-- their way) by its skirt and a lane, and of the deposits.
local function freeSpot(s, bpId, tick)
    local r = footprintRadius(bpId)
    local lane = is(bpId, 'FACTORY') and 4 or 1
    local hx, hz = bot.home[1], bot.home[2]
    local w, h = bot.mapSize[1], bot.mapSize[2]
    local turn = rand() * 6.2832
    for ring = 1, 10 do
        local radius = 8 + ring * 5
        local steps = 6 + ring * 2
        for i = 1, steps do
            local a = turn + i * 6.2832 / steps
            local x = math.floor(hx + math.cos(a) * radius) + 0.5
            local z = math.floor(hz + math.sin(a) * radius) + 0.5
            local ok = x > 8 and z > 8 and x < w - 8 and z < h - 8 and not isBlocked(x, z, tick)
            if ok then
                for _, st in s.structures do
                    local need = r + st.r + lane
                    if math.abs(st.x - x) < need and math.abs(st.z - z) < need then ok = false break end
                end
            end
            if ok then
                for _, p in bot.pending do
                    local need = r + footprintRadius(p.bp) + lane
                    if math.abs(p.x - x) < need and math.abs(p.z - z) < need then ok = false break end
                end
            end
            if ok then
                for _, d in bot.deposits do
                    if dist2(d.x, d.z, x, z) < (r + 3) * (r + 3) then ok = false break end
                end
            end
            if ok then return x, z end
        end
    end
    return nil
end

local function economy()
    local e = GetEconomyTotals()
    local function ratio(kind)
        local max = e.maxStorage[kind]
        return max > 0 and e.stored[kind] / max or 0
    end
    return {
        massRatio = ratio('MASS'),
        energyRatio = ratio('ENERGY'),
        mass = e.stored.MASS,
        -- A second's income (the totals are a tick's).
        massIncome = e.income.MASS * 10,
        energyIncome = e.income.ENERGY * 10,
        -- What the economy bar shows spent (asked for) a second.
        energyUse = e.lastUseRequested.ENERGY * 10,
    }
end

-- What builder `u` builds next, and where; nil for nothing.
local function chooseBuild(s, u, econ, tick)
    local builderBp = u:GetUnitId()
    local p = u:GetPosition()
    local counts = s.counts
    local function have(name) return (counts[name] or 0) + pendingOf(role(name) or '') end
    local function can(name) local id = role(name) return id and canBuild(builderBp, id) and id end

    local landFactory, pgen, mex = can('landFactory'), can('pgen'), can('mex')
    -- The opening: a factory first.
    if landFactory and have('landFactory') == 0 then return landFactory end
    -- Power when the store runs low, or before it does while there are
    -- fewer generators than the factories and extractors want; a few at
    -- once with more engineers.
    local pgensAtOnce = 1 + math.floor(table.getn(s.engineers) / 3)
    local wantPgens = 2 * (have('landFactory') + have('airFactory')) + math.floor((counts.mex or 0) / 3)
    local low = econ.energyRatio < 0.25 or (econ.energyRatio < 0.6 and have('pgen') < wantPgens)
    if pgen and low and pendingOf(pgen) < pgensAtOnce then return pgen end
    -- Mass: the nearest free deposit (the commander stays near home).
    if mex then
        local range = is(builderBp, 'COMMAND') and 40 or 250
        local d = freeDeposit(s, p[1], p[3], range, tick)
        if d then return mex, d.x, d.z end
    end
    -- Power when the economy bar shows more asked for than made.
    if pgen and econ.energyUse > econ.energyIncome * 0.85 and econ.energyRatio < 0.8 and pendingOf(pgen) < pgensAtOnce then return pgen end
    -- More factories while mass piles up.
    local factories = have('landFactory') + have('airFactory')
    local maxFactories = math.min(12, 2 + math.floor((counts.mex or 0) / 3))
    if econ.massRatio > 0.4 and factories < maxFactories then
        local air = can('airFactory')
        if air and have('airFactory') == 0 and have('landFactory') >= 2 then return air end
        if landFactory then return landFactory end
    end
    if pgen and econ.energyRatio < 0.8 and pendingOf(pgen) < 1 then return pgen end
    return nil
end

local function buildWith(s, u, econ, tick)
    local bpId, x, z = chooseBuild(s, u, econ, tick)
    if not bpId then return false end
    if not x then
        x, z = freeSpot(s, bpId, tick)
        if not x then return false end
    end
    __engine_build_click({ u }, bpId, { x, 0, z }, true)
    table.insert(bot.pending, { bp = bpId, x = x, z = z, builder = u:GetEntityId(), tick = tick })
    ordered(u, tick)
    bot.stats.builds = bot.stats.builds + 1
    return true
end

-- What an idle factory makes next.
local function factoryOrder(s, f)
    local fBp = f:GetUnitId()
    local function can(name) local id = role(name) return id and canBuild(fBp, id) and id end
    if is(fBp, 'AIR') then
        local choice = rand() < 0.5 and can('interceptor') or can('bomber')
        return choice or can('interceptor'), 2
    end
    local engineers = table.getn(s.engineers)
    local wantEngineers = math.min(ENGINEERS_MAX, ENGINEERS_BASE + ENGINEERS_PER_FACTORY * (s.counts.landFactory or 0))
    if engineers < 2 and can('engineer') then return can('engineer'), 2 end
    if engineers < wantEngineers and can('engineer') and rand() < 0.6 then return can('engineer'), 1 end
    local r = rand()
    local tank = can('tank2') or can('tank')
    if r < 0.6 and tank then return tank, 3 end
    if r < 0.8 and can('artillery') then return can('artillery'), 2 end
    if can('antiAir') then return can('antiAir'), 1 end
    return tank, 2
end

-- The enemy start spot an attack goes to: the nearest to `x, z`, now and
-- then another.
local function target(x, z)
    if table.getn(bot.enemies) == 0 then return nil end
    if rand() < 0.25 then return pick(bot.enemies) end
    local best, bestD
    for _, e in bot.enemies do
        local d = dist2(e.x, e.z, x, z)
        if not bestD or d < bestD then best, bestD = e, d end
    end
    return best
end

local function pass(tick)
    local s = survey()
    settlePending(s, tick)
    local econ = economy()
    local orders = 0

    -- Builders: the commander first, then engineers.
    local builders = {}
    if s.acu then table.insert(builders, s.acu) end
    for _, e in s.engineers do table.insert(builders, e) end
    for _, u in builders do
        if orders >= MAX_ORDERS then break end
        if idle(u, tick) and buildWith(s, u, econ, tick) then orders = orders + 1 end
    end

    -- Factories: an idle one gets a few units queued; a tech 1 land
    -- factory is upgraded once the economy carries it.
    for _, f in s.factories do
        if orders >= MAX_ORDERS then break end
        if idle(f, tick) then
            local fBp = f:GetUnitId()
            local t2 = role('landFactory2')
            if t2 and is(fBp, 'LAND') and is(fBp, 'TECH1') and (s.counts.factory2 or 0) < math.max(1, math.floor((s.counts.landFactory or 0) / 3)) and (s.counts.landFactory or 0) >= 2
                and econ.massIncome >= 8 and econ.massRatio > 0.3 and canBuild(fBp, t2) then
                IssueBlueprintCommandToUnit(f, 'UNITCOMMAND_Upgrade', t2, 1, true)
                s.counts.factory2 = (s.counts.factory2 or 0) + 1
                bot.stats.upgrades = bot.stats.upgrades + 1
            else
                local bpId, n = factoryOrder(s, f)
                if bpId then
                    IssueBlueprintCommandToUnits({ f }, 'UNITCOMMAND_BuildFactory', bpId, n, false)
                    bot.stats.factoryOrders = bot.stats.factoryOrders + 1
                end
            end
            ordered(f, tick)
            orders = orders + 1
        end
    end

    -- Mass and energy to spare: upgrade an extractor, two at a time.
    local mex2 = role('mex2')
    if mex2 and orders < MAX_ORDERS and econ.massRatio > 0.6 and econ.energyRatio > 0.6 then
        local upgrading, candidate = 0, nil
        for _, m in s.mexes do
            local mBp = m:GetUnitId()
            if is(mBp, 'TECH1') then
                if not idle(m, tick) then
                    upgrading = upgrading + 1
                elseif not candidate and canBuild(mBp, mex2) then
                    candidate = m
                end
            end
        end
        if candidate and upgrading < 2 then
            IssueBlueprintCommandToUnit(candidate, 'UNITCOMMAND_Upgrade', mex2, 1, true)
            ordered(candidate, tick)
            bot.stats.upgrades = bot.stats.upgrades + 1
            orders = orders + 1
        end
    end

    -- The army: idle units at home wait for a wave; idle ones away (an
    -- attack-move done) go on to another target.
    local home, away = {}, {}
    for _, u in s.army do
        if idle(u, tick) then
            local p = u:GetPosition()
            if dist2(p[1], p[3], bot.home[1], bot.home[2]) < HOME_RADIUS * HOME_RADIUS then
                table.insert(home, u)
            else
                table.insert(away, u)
            end
        end
    end
    if orders < MAX_ORDERS and table.getn(home) >= bot.waveSize then
        local t = target(bot.home[1], bot.home[2])
        if t then
            IssueUnitCommand(home, 'UNITCOMMAND_AggressiveMove', { t.x, 0, t.z }, true)
            for _, u in home do ordered(u, tick) end
            bot.waves = bot.waves + 1
            bot.waveSize = math.min(WAVE_MAX, bot.waveSize + WAVE_GROWTH)
            bot.stats.attacks = bot.stats.attacks + 1
            LOG(string.format('player bot: wave %d of %d units to %s (%.0f, %.0f) at tick %d', bot.waves, table.getn(home), t.name, t.x, t.z, tick))
            orders = orders + 1
        end
    end
    if orders < MAX_ORDERS and table.getn(away) > 0 then
        local p = away[1]:GetPosition()
        local t = target(p[1], p[3])
        if t then
            IssueUnitCommand(away, 'UNITCOMMAND_AggressiveMove', { t.x, 0, t.z }, true)
            for _, u in away do ordered(u, tick) end
            bot.stats.attacks = bot.stats.attacks + 1
            orders = orders + 1
        end
    end

    bot.passes = bot.passes + 1
    if math.mod(bot.passes, 100) == 0 then
        local recent = {}
        for id, at in bot.ordered do
            if tick - at < ORDER_GRACE then recent[id] = at end
        end
        bot.ordered = recent
    end
    if math.mod(bot.passes, 30) == 0 then
        local c = s.counts
        LOG(string.format('player bot: tick %d mass %.0f (+%.1f/s) energy %.0f%% | engineers %d factories %d (t2 %d) mex %d pgen %d army %d | builds %d (failed %d) upgrades %d factory orders %d waves %d',
            tick, econ.mass, econ.massIncome, econ.energyRatio * 100, table.getn(s.engineers), (c.landFactory or 0) + (c.airFactory or 0), c.factory2 or 0,
            c.mex or 0, c.pgen or 0, table.getn(s.army), bot.stats.builds, bot.stats.failed, bot.stats.upgrades, bot.stats.factoryOrders, bot.waves))
    end
end

local function onBeat()
    local tick = GameTick()
    if tick < bot.nextPass or SessionIsGameOver() then return end
    bot.nextPass = tick + PASS_TICKS
    if not bot.army then
        local ok, ready = pcall(setUp)
        if not ok then
            WARN('player bot: set up failed: ' .. tostring(ready))
            GameMain.RemoveBeatFunction(onBeat)
            return
        end
        if not ready then return end
    end
    local ok, err = pcall(pass, tick)
    if not ok then
        bot.errors = bot.errors + 1
        if bot.errors <= 5 then WARN('player bot: ' .. tostring(err)) end
    end
end

GameMain.AddBeatFunction(onBeat)
-- For scripts and tests: what it has done.
__player_bot = bot
