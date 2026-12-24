-- Scenario test (tests/scenarios.rs): a ship or submarine an engineer builds
-- is on the water from its first tick to its last (#350): an Atlantis or a
-- Tempest (experimentals, so in the Water layer, not dived) and a sonar
-- platform. It lay on the seabed until it was first given an order. Moho's
-- build site is the ground only for a footprint that may stand on the
-- seabed, else the water (MohoEngine.dll `COORDS_Elevation` 0x100f86f0). An
-- amphibious experimental stands on the seabed.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
ForkThread(function()
    local ok, err = pcall(function()
        WaitTicks(2)
        local b = ArmyBrains[1]
        b:__engine_SetStorage("MASS", 5000000) b:__engine_SetStorage("ENERGY", 50000000)
        b:GiveResource("MASS", 5000000) b:GiveResource("ENERGY", 50000000)
        local function depth(x, z) return GetSurfaceHeight(x, z) - GetTerrainHeight(x, z) end
        local sites = {}
        local w, h = GetMapSize()
        for z = 100, h - 100, 50 do
            for x = 100, w - 100, 50 do
                local lo = 99
                for dx = -20, 20, 10 do for dz = -20, 20, 10 do lo = math.min(lo, depth(x + dx, z + dz)) end end
                if lo > 8 then table.insert(sites, { x, z }) end
            end
        end
        check(table.getn(sites) >= 4, 'deep water sites')
        for i, c in { { 'uel0309', 'ues0401', 'Water' }, { 'ual0309', 'uas0401', 'Water' }, { 'uel0309', 'ues0305', 'Water' }, { 'url0309', 'xrl0403', 'Seabed' } } do
            local x, z = sites[i][1], sites[i][2]
            local e = CreateUnitHPR(c[1], 'ARMY_1', x + 14, GetSurfaceHeight(x, z), z, 0, 0, 0)
            e:SetBuildRate(4000)
            WaitTicks(3)
            IssueBuildMobile({ e }, { x + 0.5, GetSurfaceHeight(x, z), z + 0.5 }, c[2], {})
            local u, finished
            local lo, hi, layers = 99, -99, {}
            for _ = 1, 600 do
                WaitTicks(1)
                u = u or e:GetFocusUnit()
                if u then
                    local p = u:GetPosition()
                    local want = c[3] == 'Water' and GetSurfaceHeight(p[1], p[3]) or GetTerrainHeight(p[1], p[3])
                    lo, hi = math.min(lo, p[2] - want), math.max(hi, p[2] - want)
                    layers[u:GetCurrentLayer()] = true
                    -- A few seconds past the finish.
                    if u:GetFractionComplete() == 1 then finished = (finished or 0) + 1 end
                    if finished == 60 then break end
                end
            end
            check(finished == 60, c[2] .. ' is built')
            note(string.format('%s %.2f..%.2f from its place', c[2], lo, hi))
            check(lo > -0.05 and hi < 0.05, string.format('%s stays at its height: %.2f..%.2f off', c[2], lo, hi))
            check(layers[c[3]] and table.getsize(layers) == 1, c[2] .. ' is in the ' .. c[3] .. ' layer throughout')
        end
    end)
    if not ok then check(false, tostring(err)) end
    ScenarioResult.done = true
end)
