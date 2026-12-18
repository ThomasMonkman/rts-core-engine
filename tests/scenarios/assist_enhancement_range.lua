-- Scenario test (tests/scenarios.rs): engineers told to assist (guard) an
-- upgrading commander work from build range (#324). Moho's guard task gives
-- the job to a repair task on the commander (MohoEngine.dll 0x101fda10: the
-- guarded unit itself when it's damaged or `Enhancing`), which works from
-- build range. Those already in range stay where they stand, one further out
-- walks only until it's in range, and all of them help. (Ours walked right up
-- to the commander, as a guard with nothing to do settles.)
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
ForkThread(function()
    local ok, err = pcall(function()
        WaitTicks(2)
        local b = ArmyBrains[1]
        b:__engine_SetStorage("MASS", 50000) b:__engine_SetStorage("ENERGY", 500000)
        b:GiveResource("MASS", 50000) b:GiveResource("ENERGY", 500000)
        local ax, az = 420, 600
        local function engineer(dx, dz) return CreateUnitHPR('uel0105', 'ARMY_1', ax + dx, GetTerrainHeight(ax + dx, az + dz), az + dz, 0, 0, 0) end
        local acu = CreateUnitHPR('uel0001', 'ARMY_1', ax, GetTerrainHeight(ax, az), az, 0, 0, 0)
        local near = { engineer(5, 0), engineer(-5, 0), engineer(0, 5), engineer(0, -5) }
        local far = engineer(25, 0)
        WaitTicks(5)
        IssueScript({ acu }, { TaskName = 'EnhanceTask', Enhancement = 'AdvancedEngineering' })
        WaitTicks(3)
        local start = {}
        for i, e in near do local p = e:GetPosition() start[i] = { p[1], p[3] } end
        local all = { far }
        for _, e in near do table.insert(all, e) end
        IssueGuard(all, acu)
        WaitTicks(150)
        check(acu:IsUnitState('Enhancing'), 'still upgrading')
        local function away(e) local p, a = e:GetPosition(), acu:GetPosition() return VDist2(p[1], p[3], a[1], a[3]) end
        for i, e in near do
            local p = e:GetPosition()
            local moved = VDist2(p[1], p[3], start[i][1], start[i][2])
            check(moved < 0.5, string.format('engineer %d, in range, stays put: moved %.2f, now %.2f away', i, moved, away(e)))
            check(e:IsUnitState('Repairing'), 'engineer ' .. i .. ' helps')
        end
        check(away(far) > 4 and away(far) < 9, string.format('the far one stops in range, not at the commander: %.2f away', away(far)))
        check(far:IsUnitState('Repairing'), 'the far one helps')
        note(string.format('near %.2f %.2f %.2f %.2f far %.2f away', away(near[1]), away(near[2]), away(near[3]), away(near[4]), away(far)))
    end)
    if not ok then check(false, tostring(err)) end
    ScenarioResult.done = true
end)
