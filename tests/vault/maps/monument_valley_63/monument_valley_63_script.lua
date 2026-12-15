-- Monument Valley 63: start positions for armies 13-63, added when the
-- script loads (after the save's markers, before the armies' brains look up
-- their start markers). Deterministic: a fixed grid, filtered to flat dry
-- ground, then farthest-point picks from the original 12 starts.
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')

local ORIGINAL, TOTAL = 12, 63
local markers = Scenario.MasterChain._MASTERCHAIN_.Markers

-- The added armies get the save's empty player army (InitializeArmies sets
-- up only armies the save has: economy, commander). The save's ARMY_17 is
-- the adaptive map's civilian army (a base, jammers): here it's a player too.
for army = ORIGINAL + 1, TOTAL do
    Scenario.Armies['ARMY_' .. army] = table.deepcopy(Scenario.Armies.ARMY_1)
end

local function flat(x, z)
    local h = GetTerrainHeight(x, z)
    if GetSurfaceHeight(x, z) > h + 0.05 then return false end
    for _, d in {{6, 0}, {-6, 0}, {0, 6}, {0, -6}, {6, 6}, {-6, -6}, {6, -6}, {-6, 6}} do
        local hx, hz = x + d[1], z + d[2]
        if math.abs(GetTerrainHeight(hx, hz) - h) > 2 or GetSurfaceHeight(hx, hz) > GetTerrainHeight(hx, hz) + 0.05 then return false end
    end
    return true
end

local chosen = {}
for i = 1, ORIGINAL do
    local p = markers['ARMY_' .. i].position
    table.insert(chosen, { p[1], p[3] })
end
local candidates = {}
for x = 24, 488, 8 do
    for z = 24, 488, 8 do
        if flat(x, z) then table.insert(candidates, { x, z }) end
    end
end
-- Distance to the nearest chosen start, kept up to date as starts are added.
local nearest = {}
for i, c in candidates do
    local best = math.huge
    for _, p in chosen do
        best = math.min(best, (c[1] - p[1]) * (c[1] - p[1]) + (c[2] - p[2]) * (c[2] - p[2]))
    end
    nearest[i] = best
end
for army = ORIGINAL + 1, TOTAL do
    local pick, far = nil, -1
    for i, c in candidates do
        if nearest[i] > far then pick, far = i, nearest[i] end
    end
    if not pick then break end
    local c = candidates[pick]
    markers['ARMY_' .. army] = {
        color = 'ff800080', type = 'Blank Marker', prop = '/env/common/props/markers/M_Blank_prop.bp',
        orientation = { 0, 0, 0 }, position = { c[1], GetTerrainHeight(c[1], c[2]), c[2] },
    }
    for i, o in candidates do
        nearest[i] = math.min(nearest[i], (o[1] - c[1]) * (o[1] - c[1]) + (o[2] - c[2]) * (o[2] - c[2]))
    end
end

function OnPopulate()
    ScenarioUtils.InitializeArmies()
end

function OnStart()
end
