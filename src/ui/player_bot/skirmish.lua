-- The player bot's skirmish mode: a sparring partner that plays to win,
-- on the core's world model and actions (`core.lua`, given as `...`).
--
-- Each pass (every second of game time, spread over its beats):
-- - looks: its own units, the enemy as the map shows it (remembered, with
--   where and when) and a threat map from that memory, which fades;
-- - builds: a land factory, extractors on the nearest free deposits, power
--   ahead of demand (counting what is on its way), more factories and an
--   air factory as mass allows; each spot's build ghost is looked at first;
-- - makes units: engineers, a scout or two, then tanks, artillery and
--   anti-air, more anti-air (and interceptors) the more enemy air it has
--   seen; upgrades factories and extractors to tech 2 when the economy
--   carries it;
-- - scouts: the enemy start spots first, then the spot it knows least;
-- - fights: if the enemy threatens its base or extractors, the army goes
--   there; else it attacks the weakest worthwhile target it knows
--   (outlying extractors and expansions, then the base) once its army
--   clearly outweighs the threat there, and pulls back when clearly losing.
-- No per-unit micro: orders go to the army as a whole.

local Core = ...
local bot = Core.bot
local is = Core.Is

-- Engineers kept, by land factories.
local ENGINEERS_BASE, ENGINEERS_PER_FACTORY, ENGINEERS_MAX = 3, 1, 10
-- The army goes out once it is worth this much (mass) and this many units,
-- and outweighs the target's threat by ATTACK_EDGE; it pulls back when the
-- threat about it outweighs it by RETREAT_EDGE.
local ATTACK_MIN_VALUE, ATTACK_MIN_UNITS = 300, 6
local ATTACK_EDGE, RETREAT_EDGE = 1.5, 1.3
-- After pulling back, it waits this long (ticks) before going out again,
-- unless its army has grown by a third.
local REGROUP_TICKS = 450
-- How far from home (and from an extractor) enemy units count as a threat
-- to it, and how far from home units count as at home.
local BASE_RADIUS, MEX_RADIUS, HOME_RADIUS = 70, 20, 50
-- How long (ticks) a scout takes to go and look, at most.
local SCOUT_TRIP = 900

Core.Roles({
    mex = { 'b1103' },
    mex2 = { 'b1202' },
    pgen = { 'b1101' },
    landFactory = { 'b0101' },
    airFactory = { 'b0102' },
    landFactory2 = { 'b0201' },
    engineer = { 'l0105' },
    landScout = { 'l0101' },
    airScout = { 'a0101' },
    tank = { 'l0201', 'l0107' },
    artillery = { 'l0103' },
    antiAir = { 'l0104' },
    tank2 = { 'l0202' },
    antiAir2 = { 'l0205' },
    interceptor = { 'a0102' },
    bomber = { 'a0103' },
})
local role = Core.Role

-- The skirmish's own state.
local plan = {
    -- What the army is doing: nil (gathering at home), or {kind = 'attack' |
    -- 'defend', x, z, tick}.
    mission = nil,
    -- The last pull-back: {tick, army value then}.
    regroup = nil,
    -- Scouts' trips: id -> tick sent.
    scouting = {},
    scoutsMade = 0,
}

local function energyPerSecond(bpId)
    local bp = bpId and __blueprints[bpId]
    return bp and bp.Economy and bp.Economy.ProductionPerSecondEnergy or 0
end

--------------------------------------------------------------------------
-- Building.

-- What builder `u` builds next, and where (nil, nil: nothing, or not yet:
-- the ghosts are being looked at).
local function chooseBuild(s, u, econ, tick)
    local builderBp = u:GetUnitId()
    local p = u:GetPosition()
    local counts = s.counts
    local function have(name) return (counts[name] or 0) + Core.PendingOf(role(name) or '') end
    local function can(name) local id = role(name) return id and Core.CanBuild(builderBp, id) and id end

    local landFactory, mex = can('landFactory'), can('mex')
    local pgen = can('pgen')
    -- The opening: a factory first.
    if landFactory and have('landFactory') == 0 then return landFactory end
    -- Power ahead of demand: what is asked for (smoothed over passes),
    -- against what is made plus the generators on their way. Storage
    -- running dry always wants one more.
    local function power()
        if not pgen then return nil end
        local pendingPgens = Core.PendingOf(pgen)
        local supply = econ.energyIncome + pendingPgens * energyPerSecond(pgen)
        local demand = bot.energyDemand * 1.15 + 5
        local atOnce = 1 + math.floor(table.getn(s.engineers) / 4)
        if pendingPgens >= atOnce then return nil end
        -- (A demand spike doesn't buy more than the base can use.)
        if have('pgen') >= 2 + (counts.mex or 0) + 3 * (counts.landFactory or 0) + 4 * (counts.airFactory or 0) and econ.energyRatio > 0.05 then return nil end
        if econ.energyRatio < 0.15 and pendingPgens == 0 then return pgen end
        if econ.energyRatio < 0.9 and supply < demand then return pgen end
        return nil
    end
    -- Mass first while there is power: the nearest free deposit (the
    -- commander stays near home).
    if mex and econ.energyRatio >= 0.15 then
        local range = is(builderBp, 'COMMAND') and 60 or 250
        local d = Core.FreeDeposit(s, mex, p[1], p[3], range, tick)
        if d then return mex, d.x, d.z end
    end
    local wantPower = power()
    if wantPower then return wantPower end
    -- More factories while mass piles up, as many as the mass income feeds.
    local factories = have('landFactory') + have('airFactory')
    local maxFactories = math.min(10, 1 + math.floor(econ.massIncome / 5))
    if econ.massRatio > 0.25 and factories < maxFactories then
        local air = can('airFactory')
        local wantAir = have('airFactory') == 0 and (have('landFactory') >= 3 or bot.threat.totals.air > 100)
        if air and wantAir then return air end
        if landFactory then return landFactory end
    end
    return nil
end

local function buildWith(s, u, econ, tick)
    local bpId, x, z = chooseBuild(s, u, econ, tick)
    if not bpId then return false end
    if not x then
        x, z = Core.FreeSpot(s, bpId, tick)
        if not x then return false end
    end
    Core.BuildAt(u, bpId, x, z, tick)
    return true
end

--------------------------------------------------------------------------
-- Factories.

-- The share of anti-air in what it makes: more the more enemy air it has
-- seen, against the land threat.
local function antiAirShare(s)
    local t = bot.threat.totals
    local share = 0.1
    if t.air > 0 then share = math.min(0.5, 0.15 + t.air / (t.air + t.land + 1)) end
    -- Already plenty.
    if (s.counts.antiAir or 0) > table.getn(s.army) * share + 2 then share = share * 0.5 end
    return share
end

-- What an idle factory makes next, and how many.
local function factoryOrder(s, f)
    local fBp = f:GetUnitId()
    local function can(name) local id = role(name) return id and Core.CanBuild(fBp, id) and id end
    local aa = antiAirShare(s)
    if is(fBp, 'AIR') then
        if table.getn(s.scouts) == 0 and can('airScout') and plan.scoutsMade < 6 then
            plan.scoutsMade = plan.scoutsMade + 1
            return can('airScout'), 1
        end
        -- Interceptors against air, else bombers now and then.
        if bot.threat.totals.air > 0 or Core.Rand() < 0.6 then return can('interceptor'), 2 end
        return can('bomber') or can('interceptor'), 2
    end
    local engineers = table.getn(s.engineers)
    local wantEngineers = math.min(ENGINEERS_MAX, ENGINEERS_BASE + ENGINEERS_PER_FACTORY * (s.counts.landFactory or 0))
    if engineers < 2 and can('engineer') then return can('engineer'), 2 end
    if table.getn(s.scouts) == 0 and plan.scoutsMade < 2 and can('landScout') then
        plan.scoutsMade = plan.scoutsMade + 1
        return can('landScout'), 1
    end
    if engineers < wantEngineers and can('engineer') and Core.Rand() < 0.5 then return can('engineer'), 1 end
    local r = Core.Rand()
    if r < aa then return can('antiAir2') or can('antiAir'), 2 end
    local tank = can('tank2') or can('tank')
    if r < aa + 0.65 * (1 - aa) and tank then return tank, 3 end
    if can('artillery') then return can('artillery'), 2 end
    return tank, 2
end

--------------------------------------------------------------------------
-- Scouting.

-- Where a scout looks next: an enemy start spot not looked at yet, else
-- the start spot or extractor seen longest ago.
local function scoutTarget(tick)
    local best, bestAge = nil, -1
    for _, e in bot.enemies do
        local age = tick - e.seen
        if age > bestAge then best, bestAge = e, age end
    end
    if best and bestAge > 1200 then return best end
    -- A deposit far from home, now and then.
    local d = Core.Pick(bot.deposits)
    return d and { x = d.x, z = d.z } or best
end

local function scout(s, tick)
    for _, u in s.scouts do
        local id = u:GetEntityId()
        local sent = plan.scouting[id]
        if Core.Idle(u, tick) or (sent and tick - sent > SCOUT_TRIP) then
            local t = scoutTarget(tick)
            if t then
                -- (What it is sent to look at counts as looked at.)
                t.seen = tick
                Core.Move({ u }, t.x, t.z, tick)
                plan.scouting[id] = tick
                bot.stats.scouts = bot.stats.scouts + 1
            end
        end
    end
    -- What the map shows near a start spot now counts as looked at there.
    for _, e in bot.enemies do
        for _, u in s.scouts do
            local p = u:GetPosition()
            if Core.Dist2(p[1], p[3], e.x, e.z) < 40 * 40 then e.seen = tick end
        end
    end
end

--------------------------------------------------------------------------
-- The army.

-- The worst threat to the base or an extractor, if any: where.
local function threatToBase(s)
    local worst, worstLand = nil, 0
    local function check(x, z, radius)
        local t = Core.ThreatAt(x, z, radius)
        local danger = t.land + t.air
        if danger > worstLand then worst, worstLand = { x = x, z = z }, danger end
    end
    check(bot.home[1], bot.home[2], BASE_RADIUS)
    for _, m in s.mexes do
        if not m:IsDead() then
            local p = m:GetPosition()
            check(p[1], p[3], MEX_RADIUS)
        end
    end
    -- Only what is fresh (seen in the last few seconds) calls the army back:
    -- look at where it is from the memory.
    if worst then
        local fresh = false
        for _, mu in bot.memory.units do
            if not mu.structure and (mu.worth.land > 0 or mu.worth.air > 0) and bot.threat.tick - mu.tick < 100 and Core.Dist2(mu.x, mu.z, worst.x, worst.z) < (BASE_RADIUS + 20) * (BASE_RADIUS + 20) then
                fresh = true
                worst.x, worst.z = mu.x, mu.z
                break
            end
        end
        if not fresh then return nil end
    end
    return worst, worstLand
end

-- The weakest worthwhile target it knows: a cell of enemy structures,
-- outlying extractors and expansions first (away from an enemy start
-- spot), then the base; scored by value against the threat about it.
-- Unknown: the nearest enemy start spot.
local function chooseTarget()
    local best, bestScore = nil, nil
    for _, c in bot.threat.cells do
        if c.value >= 50 then
            local t = Core.ThreatAt(c.x, c.z, 40)
            local outlying = true
            for _, e in bot.enemies do
                if Core.Dist2(e.x, e.z, c.x, c.z) < 60 * 60 then outlying = false end
            end
            local danger = t.land + t.antiAir * 0.3
            local score = (danger + 50) / (c.value + (outlying and 400 or 0))
            if not bestScore or score < bestScore then
                best, bestScore = { x = c.x, z = c.z, threat = danger, outlying = outlying }, score
            end
        end
    end
    if best then return best end
    local nearest, nearestD = nil, nil
    for _, e in bot.enemies do
        local d = Core.Dist2(e.x, e.z, bot.home[1], bot.home[2])
        if not nearestD or d < nearestD then nearest, nearestD = e, d end
    end
    if not nearest then return nil end
    local t = Core.ThreatAt(nearest.x, nearest.z, 50)
    return { x = nearest.x, z = nearest.z, threat = t.land + t.antiAir * 0.3, outlying = false }
end

local function centre(units)
    local x, z, n = 0, 0, 0
    for _, u in units do
        local p = u:GetPosition()
        x, z, n = x + p[1], z + p[3], n + 1
    end
    if n == 0 then return nil end
    return x / n, z / n
end

local function valueOf(units)
    local v = 0
    for _, u in units do v = v + Core.Worth(u:GetUnitId()).value end
    return v
end

local function fight(s, tick)
    local army = s.army
    if table.getn(army) == 0 then
        plan.mission = nil
        return 0
    end
    -- Defence first.
    local danger, amount = threatToBase(s)
    if danger then
        local m = plan.mission
        if not m or m.kind ~= 'defend' or Core.Dist2(m.x, m.z, danger.x, danger.z) > 30 * 30 or tick - m.tick > 100 then
            Core.AttackMove(army, danger.x, danger.z, tick)
            if not m or m.kind ~= 'defend' then
                bot.stats.defences = bot.stats.defences + 1
                LOG(string.format(Core.Name .. ': defending (%.0f, %.0f) against threat %.0f with %d units at tick %d', danger.x, danger.z, amount, table.getn(army), tick))
            end
            plan.mission = { kind = 'defend', x = danger.x, z = danger.z, tick = tick }
            return 1
        end
        return 0
    end
    if plan.mission and plan.mission.kind == 'defend' then
        -- Done defending: home.
        plan.mission = nil
        Core.Move(army, bot.home[1], bot.home[2], tick)
        return 1
    end

    -- Out attacking: pull back when clearly losing; on to another target
    -- when there.
    local m = plan.mission
    if m and m.kind == 'attack' then
        local away = {}
        for _, u in army do
            local p = u:GetPosition()
            if Core.Dist2(p[1], p[3], bot.home[1], bot.home[2]) > HOME_RADIUS * HOME_RADIUS then table.insert(away, u) end
        end
        local cx, cz = centre(away)
        if cx then
            local t = Core.ThreatAt(cx, cz, 48)
            local mine = valueOf(away)
            if t.land > mine * RETREAT_EDGE and t.land > 100 then
                Core.Move(away, bot.home[1], bot.home[2], tick)
                plan.mission = nil
                -- (Not out again until it is clearly stronger, or a while.)
                plan.regroup = { tick = tick, value = s.armyValue }
                bot.stats.retreats = bot.stats.retreats + 1
                LOG(string.format(Core.Name .. ': pulling back (army %.0f against threat %.0f) at tick %d', mine, t.land, tick))
                return 1
            end
        end
        -- Arrived, or all idle: pick the next target (below).
        local idle = 0
        for _, u in army do if Core.Idle(u, tick) then idle = idle + 1 end end
        if idle < table.getn(army) * 0.7 and tick - m.tick < 1800 then
            -- New units join the attack.
            local fresh = {}
            for _, u in army do
                local p = u:GetPosition()
                if Core.Idle(u, tick) and Core.Dist2(p[1], p[3], bot.home[1], bot.home[2]) < HOME_RADIUS * HOME_RADIUS then table.insert(fresh, u) end
            end
            if table.getn(fresh) >= 4 then
                Core.AttackMove(fresh, m.x, m.z, tick)
                return 1
            end
            return 0
        end
    end

    -- Choose a target and go when strong enough.
    local target = chooseTarget()
    if not target then return 0 end
    local mine = s.armyValue
    local r = plan.regroup
    if r and tick - r.tick < REGROUP_TICKS and mine < r.value * 1.3 then return 0 end
    if mine >= ATTACK_MIN_VALUE and table.getn(army) >= ATTACK_MIN_UNITS and mine > target.threat * ATTACK_EDGE then
        Core.AttackMove(army, target.x, target.z, tick)
        plan.mission = { kind = 'attack', x = target.x, z = target.z, tick = tick }
        bot.stats.attacks = bot.stats.attacks + 1
        LOG(string.format(Core.Name .. ': attack %d of %d units (%.0f) on %s (%.0f, %.0f), threat there %.0f, at tick %d', bot.stats.attacks, table.getn(army), mine, target.outlying and 'an outlying target' or 'the base', target.x, target.z, target.threat, tick))
        return 1
    end
    if m then
        -- Not strong enough to go on: gather at home.
        plan.mission = nil
        Core.Move(army, bot.home[1], bot.home[2], tick)
        return 1
    end
    return 0
end

--------------------------------------------------------------------------
-- The pass.

local MAX_ORDERS = 8

local function pass(tick)
    bot.stage = 'survey'
    local s = Core.Survey()
    if s.acu then
        bot.commanderSeen = tick
    elseif not bot.commanderLost and bot.commanderSeen then
        bot.commanderLost = tick
        LOG(string.format(Core.Name .. ': commander lost at tick %d', tick))
    end
    bot.stage = 'settle'
    Core.SettlePending(s, tick)
    bot.stage = 'remember'
    Core.Remember(tick)
    bot.stage = 'threat'
    Core.RebuildThreat(tick)
    local econ = Core.Economy()
    bot.energyDemand = (bot.energyDemand or econ.energyUse) * 0.8 + econ.energyUse * 0.2
    local orders = 0

    bot.stage = 'builders'
    -- Builders: the commander first, then engineers.
    local builders = {}
    if s.acu then table.insert(builders, s.acu) end
    for _, e in s.engineers do table.insert(builders, e) end
    for _, u in builders do
        if orders >= MAX_ORDERS then break end
        if not u:IsDead() and Core.Idle(u, tick) and buildWith(s, u, econ, tick) then orders = orders + 1 end
        Core.Step(4)
    end

    bot.stage = 'factories'
    -- Factories: an idle one gets a few units queued; a tech 1 land
    -- factory is upgraded once the economy carries it.
    for _, f in s.factories do
        if orders >= MAX_ORDERS then break end
        if not f:IsDead() and Core.Idle(f, tick) then
            local fBp = f:GetUnitId()
            local t2 = role('landFactory2')
            if t2 and is(fBp, 'LAND') and is(fBp, 'TECH1') and (s.counts.factory2 or 0) < math.max(1, math.floor((s.counts.landFactory or 0) / 3)) and (s.counts.landFactory or 0) >= 2
                and econ.massIncome >= 20 and econ.massRatio > 0.3 and econ.energyRatio > 0.5 and Core.CanBuild(fBp, t2) then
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
            Core.Ordered(f, tick)
            orders = orders + 1
        end
        Core.Step(4)
    end

    -- Mass and energy to spare, and past the opening: upgrade an
    -- extractor, two at a time.
    local mex2 = role('mex2')
    if mex2 and orders < MAX_ORDERS and tick > 3000 and econ.massRatio > 0.5 and econ.energyRatio > 0.6 and econ.energyIncome > econ.energyUse * 1.3 then
        local upgrading, candidate = 0, nil
        for _, m in s.mexes do
            local mBp = m:GetUnitId()
            if is(mBp, 'TECH1') then
                if not Core.Idle(m, tick) then
                    upgrading = upgrading + 1
                elseif not candidate and Core.CanBuild(mBp, mex2) then
                    candidate = m
                end
            end
        end
        if candidate and upgrading < 2 then
            IssueBlueprintCommandToUnit(candidate, 'UNITCOMMAND_Upgrade', mex2, 1, true)
            Core.Ordered(candidate, tick)
            bot.stats.upgrades = bot.stats.upgrades + 1
            orders = orders + 1
        end
    end
    Core.Step()

    bot.stage = 'scouts'
    scout(s, tick)
    Core.Step()
    bot.stage = 'army'
    fight(s, tick)
    bot.stage = 'idle'

    bot.passes = bot.passes + 1
    if math.mod(bot.passes, 100) == 0 then
        Core.ForgetOrders(tick)
        Core.ForgetGhosts(tick)
    end
    if math.mod(bot.passes, 30) == 0 then
        local c = s.counts
        local known = 0
        for _, _ in bot.memory.units do known = known + 1 end
        local t = bot.threat.totals
        LOG(string.format(Core.Name .. ': tick %d mass %.0f (+%.1f/s) energy %.0f%% (+%.0f/s, -%.0f/s) | engineers %d factories %d (t2 %d) mex %d pgen %d army %d (%.0f) units %d | enemy known %d threat land %.0f air %.0f | builds %d (failed %d, ghosts red %d) upgrades %d waves %d defences %d retreats %d',
            tick, econ.mass, econ.massIncome, econ.energyRatio * 100, econ.energyIncome, econ.energyUse, table.getn(s.engineers), (c.landFactory or 0) + (c.airFactory or 0), c.factory2 or 0,
            c.mex or 0, c.pgen or 0, table.getn(s.army), s.armyValue, s.total, known, t.land, t.air, bot.stats.builds, bot.stats.failed, bot.stats.ghostRed, bot.stats.upgrades, bot.stats.attacks, bot.stats.defences, bot.stats.retreats))
        LOG(Core.Name .. ': cost ' .. Core.CostLine())
    end
    bot.last = s
end

bot.onGameOver = function(tick)
    local s = bot.last or { army = {}, total = 0 }
    LOG(string.format(Core.Name .. ': game over at tick %d, commander %s; units %d, army %d | %s', tick, bot.commanderLost and ('lost at ' .. bot.commanderLost) or 'alive', s.total, table.getn(s.army), Core.CostLine()))
end

Core.Run(pass)
