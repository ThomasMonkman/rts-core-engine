-- Land stress, 1v1 on a broad front, on any map with ARMY_1 and ARMY_2 start
-- spots: PER_ARMY land units a side (25k by default), spread evenly over each
-- side's half of the map rather than in a block. The map is halved across the
-- axis its two start spots are furthest apart on (east / west on Thawing
-- Glacier, north / south on Emerald Crater), with a GAP-wide strip of no-man's
-- land down the middle and water / cliffs left empty. Then both sides
-- attack-move across the middle (see ORDERS), so the whole front fights at
-- once (pathing over real terrain, not one brawl). Units spawn PER_TICK a
-- tick; both armies see the whole map and have a fixed income of mass and
-- energy.
-- Run (windowed, whole map in view; --armies 2 keeps just the two sides):
--   cargo run --release -- --no-audio --no-ai --armies 2 \
--     --map /maps/X1MP_008/X1MP_008_scenario.lua --script dev/scenes/stress/front.lua \
--     --camera 512,512,1900
-- Emerald Crater: --map /maps/SCMP_004/SCMP_004_scenario.lua
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
local PER_ARMY = rawget(_G, 'StressPerArmy') or 25000
-- Every army sees the whole map (StressFullVision = false keeps normal intel).
local FULL_VISION = rawget(_G, 'StressFullVision') ~= false
-- How the attack is ordered: 'lanes' (default) cuts each side into LANES
-- strips along the front and gives each strip one order, as a player orders
-- groups (squad-mates pass rather than push, and share a flow field);
-- 'unit' gives every unit its own order to its mirror point (every pair
-- pushes, every unit searches its own path).
local ORDERS = rawget(_G, 'StressOrders') or 'lanes'
local LANES = rawget(_G, 'StressLanes') or 16
local PER_TICK = 2500
-- Mass and energy a second each side makes: far more than any mix spends
-- (5000 Titans' shields alone take 125k energy a second).
local INCOME = rawget(_G, 'StressIncome') or 1000000
local STEP = 2   -- candidate grid spacing
local EDGE = 12  -- kept clear of the map edge
local GAP = 60   -- width of the no-man's land down the middle

-- Each side's mix (T1 tank / assault bot, T2 tank, T3 bot, T1 light bot or
-- artillery, T2 AA), by faction; StressFactions = {'uef', 'cybran'} picks them.
local MIXES = {
    uef = {'uel0201', 'uel0202', 'uel0303', 'uel0106', 'uel0205'},
    aeon = {'ual0201', 'ual0202', 'ual0303', 'ual0106', 'ual0205'},
    cybran = {'url0107', 'url0202', 'url0303', 'url0103', 'url0205'}, -- no Mole: 5k cloaked units slow the renderer to ~1 s a frame
}
local PICK = rawget(_G, 'StressFactions') or {'uef', 'cybran'}
local FACTIONS = {MIXES[PICK[1]], MIXES[PICK[2]]}

-- Dry and flat enough to stand on.
local function Open(x, z)
    local h = GetTerrainHeight(x, z)
    if GetSurfaceHeight(x, z) > h + 0.1 then return false end
    for _, d in {{2, 0}, {-2, 0}, {0, 2}, {0, -2}} do
        if math.abs(GetTerrainHeight(x + d[1], z + d[2]) - h) > 1.2 then return false end
    end
    return true
end

ForkThread(function()
    WaitTicks(1)
    local w, h = GetMapSize()
    local index, start = {}, {}
    for i, brain in ArmyBrains do
        local side = (brain.Name == 'ARMY_1' and 1) or (brain.Name == 'ARMY_2' and 2) or nil
        local marker = side and ScenarioUtils.GetMarker(brain.Name)
        if marker then index[side], start[side] = i, marker.position end
    end
    if not (index[1] and index[2]) then
        WARN('front stress: needs ARMY_1 and ARMY_2 start spots (--armies 2)')
        return
    end

    -- Positions as (across, along): `across` is the axis the starts are
    -- furthest apart on, `along` runs down the front.
    local on_x = math.abs(start[1][1] - start[2][1]) >= math.abs(start[1][3] - start[2][3])
    local span, length = w, h
    if not on_x then span, length = h, w end
    local function xz(a, b) if on_x then return a, b else return b, a end end
    local function across(p) if on_x then return p[1] else return p[3] end end
    -- +1: the side holds the far half (across > span / 2).
    local far = {}
    for side = 1, 2 do far[side] = across(start[side]) > across(start[3 - side]) and 1 or -1 end
    -- Heading toward the other side (0 faces +z, pi / 2 faces +x).
    local function facing(side)
        if on_x then return far[side] > 0 and -1.571 or 1.571 end
        return far[side] > 0 and 3.1416 or 0
    end

    for side = 1, 2 do
        SetArmyUnitCap(index[side], PER_ARMY + 100)
    end
    SetAlliance(index[1], index[2], 'Enemy')
    -- A fixed income, so shields, stealth and the rest run (there are no
    -- commanders or economy structures): one power generator per side in
    -- the corner behind its half, unkillable and never targeted, making
    -- INCOME of each. Upkeep is paid from income with nothing stored.
    local GENERATORS = {uef = 'ueb1101', aeon = 'uab1101', cybran = 'urb1101'}
    for side = 1, 2 do
        local x, z = xz(far[side] > 0 and span - EDGE or EDGE, EDGE)
        local g = CreateUnitHPR(GENERATORS[PICK[side]], index[side], x, GetTerrainHeight(x, z), z, 0, 0, 0)
        g:SetCanTakeDamage(false)
        g:SetCanBeKilled(false)
        g:SetDoNotTarget(true)
        g:SetReclaimable(false)
        g:SetProductionPerSecondMass(INCOME)
        g:SetProductionPerSecondEnergy(INCOME)
    end
    if FULL_VISION then
        local ScenarioFramework = import('/lua/ScenarioFramework.lua')
        local radius = math.sqrt(w * w + h * h) / 2 + 10
        for side = 1, 2 do
            ScenarioFramework.CreateVisibleAreaLocation(radius, {w / 2, 0, h / 2}, 0, ArmyBrains[index[side]])
        end
    end

    -- Spots as {across, along}.
    local spots = {{}, {}}
    for a = EDGE, span - EDGE, STEP do
        local half = (a >= (span + GAP) / 2 and 1) or (a <= (span - GAP) / 2 and -1) or nil
        if half then
            local side = far[1] == half and 1 or 2
            for b = EDGE, length - EDGE, STEP do
                if Open(xz(a, b)) then table.insert(spots[side], {a, b}) end
            end
        end
    end

    local units = {{}, {}}
    for side = 1, 2 do
        local s, bps = spots[side], FACTIONS[side]
        local n = table.getn(s)
        local count = math.min(PER_ARMY, n)
        for k = 0, count - 1 do
            local p = s[math.floor(k * n / count) + 1]
            local x, z = xz(p[1], p[2])
            local u = CreateUnitHPR(bps[math.mod(k, table.getn(bps)) + 1], index[side],
                x, GetTerrainHeight(x, z), z, 0, facing(side), 0)
            if u then table.insert(units[side], {u, p}) end
            if math.mod(k + 1, PER_TICK) == 0 then WaitTicks(1) end
        end
        WaitTicks(1)
    end
    LOG('front stress: ', table.getn(units[1]), ' vs ', table.getn(units[2]), ' units spawned by tick ', GetGameTick())
    WaitSeconds(2)
    local function order(us, a, b)
        local x, z = xz(a, b)
        IssueAggressiveMove(us, {x, GetTerrainHeight(x, z), z})
    end
    if ORDERS == 'unit' then
        for side = 1, 2 do
            for _, e in units[side] do
                order({e[1]}, span - e[2][1], e[2][2]) -- mirrored across the middle
            end
        end
    else
        -- One order per lane: the lane's units to the mirror of its middle.
        local band = length / LANES
        for side = 1, 2 do
            local lanes = {}
            for _, e in units[side] do
                local l = math.min(LANES, math.floor(e[2][2] / band) + 1)
                lanes[l] = lanes[l] or {}
                table.insert(lanes[l], e[1])
            end
            local a = far[side] > 0 and span / 4 or span * 3 / 4
            for l = 1, LANES do
                if lanes[l] then order(lanes[l], a, (l - 0.5) * band) end
            end
        end
    end
    LOG('front stress: both sides ordered across at tick ', GetGameTick())
    while true do
        WaitSeconds(10)
        -- Counted by the engine (the generators aren't mobile).
        local alive = {}
        for side = 1, 2 do
            alive[side] = ArmyBrains[index[side]]:GetCurrentUnits(categories.MOBILE)
        end
        LOG('front stress: tick ', GetGameTick(), ' alive ', alive[1], ' vs ', alive[2])
    end
end)
