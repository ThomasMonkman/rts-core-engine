-- Scenario test (tests/scenarios.rs): units assisting (guarding) a structure
-- go on assisting it once its upgrade replaces it (#350). Moho's
-- `NotifyUpgrade` (MohoEngine.dll 0x102aa830) hands the old structure's
-- guards to the new one (0x102aabd2..0x102aac1a), and each guard's own order
-- then follows (its guard task, 0x101feaf6..0x101feb81), so what's queued
-- behind it stays. An assisting factory that upgrades keeps its own guard.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local function unit(bp, x, z) return CreateUnitHPR(bp, 'ARMY_1', x, GetTerrainHeight(x, z), z, 0, 0, 0) end
local function waitFor(ticks, f)
    for _ = 1, ticks do
        if f() then return true end
        WaitTicks(1)
    end
    return f()
end
ForkThread(function()
    local ok, err = pcall(function()
        WaitTicks(2)
        local b = ArmyBrains[1]
        b:__engine_SetStorage('MASS', 500000) b:__engine_SetStorage('ENERGY', 5000000)
        b:GiveResource('MASS', 500000) b:GiveResource('ENERGY', 5000000)
        -- The finished structure of `cat` at x, z.
        local function at(cat, x, z)
            for _, u in b:GetListOfUnits(cat, false) or {} do
                local p = u:GetPosition()
                if VDist2(p[1], p[3], x, z) < 2 and u:GetFractionComplete() == 1 then return u end
            end
            check(false, 'a new structure at ' .. x .. ', ' .. z)
        end
        local function guards(u, target, what)
            check(not u.Dead and u:GetGuardedUnit() == target, what .. ' guards the new structure')
        end

        -- A factory with units queued behind its upgrade.
        local factory = unit('ueb0101', 400, 600)
        local acu, eng = unit('uel0001', 409, 600), unit('uel0105', 409, 604)
        local second = unit('uel0105', 412, 604)
        -- Orders behind their guards: the engineer takes its up once it has
        -- nothing to help with, the tank keeps guarding.
        local queued, tank = unit('uel0105', 409, 596), unit('uel0201', 412, 596)
        -- An extractor: T2, then T3 behind it.
        local mex = unit('ueb1103', 440, 600)
        local early, late = unit('uel0105', 445, 600), unit('uel0105', 440, 605)
        -- A radar with nothing queued behind: a guard from before the
        -- upgrade stays, one that began during it ends (moho's task flag
        -- +0x7a, scenario `engineer_assist_queue`).
        local radar = unit('ueb3101', 470, 600)
        local radarEarly, radarLate = unit('uel0105', 474, 600), unit('uel0105', 470, 604)
        -- A factory assisting a factory; both upgrade in turn.
        local lead, helper = unit('ueb0101', 400, 640), unit('ueb0101', 420, 640)
        WaitTicks(5)
        for _, u in { acu, eng, early, late, radarEarly, radarLate } do u:SetBuildRate(60) end

        IssueGuard({ early }, mex)
        IssueGuard({ radarEarly }, radar)
        IssueFactoryAssist({ helper }, lead)
        WaitTicks(5)
        IssueUpgrade({ factory }, 'ueb0201')
        IssueBuildFactory({ factory }, 'uel0201', 20)
        IssueGuard({ acu, eng, queued, tank }, factory)
        IssueGuard({ second }, eng)
        IssueMove({ queued, tank }, { 409, GetTerrainHeight(409, 580), 580 })
        IssueUpgrade({ mex }, 'ueb1202')
        IssueUpgrade({ mex }, 'ueb1302')
        IssueUpgrade({ radar }, 'ueb3201')
        IssueUpgrade({ helper }, 'ueb0201')
        WaitTicks(5)
        IssueGuard({ late }, mex)
        IssueGuard({ radarLate }, radar)

        check(waitFor(1500, function() return factory:BeenDestroyed() end), 'the factory upgraded')
        local t2 = at(categories.ueb0201, 400, 600)
        guards(acu, t2, 'the commander')
        guards(eng, t2, 'an engineer')
        guards(tank, t2, 'a tank with an order behind its guard')
        check(table.getn(tank:GetCommandQueue()) == 2, 'the order behind its guard is still there')
        check(second:GetGuardedUnit() == eng, 'the guard of a guard keeps its guard')
        check(table.getn(t2:GetGuards()) >= 3, 'the new factory has its guards: ' .. table.getn(t2:GetGuards()))
        for _, h in { { 'commander', acu }, { 'engineer', eng }, { 'guard of a guard', second } } do
            local name, u = h[1], h[2]
            check(waitFor(300, function() local f = u:GetFocusUnit() return f ~= nil and f == t2:GetFocusUnit() end), 'the ' .. name .. ' helps with the next unit')
        end
        check(waitFor(300, function() return VDist2(queued:GetPosition()[1], queued:GetPosition()[3], 409, 580) < 2 end), 'the engineer with a move behind its guard goes on to it')

        check(waitFor(3000, function() return mex:BeenDestroyed() and table.getn(b:GetListOfUnits(categories.ueb1202, false) or {}) == 0 end), 'the extractor went to T3')
        local t3 = at(categories.ueb1302, 440, 600)
        guards(early, t3, 'an engineer from before the first upgrade')
        check(waitFor(5, function() return late:GetGuardedUnit() == nil end), 'the guard that began during an upgrade ends with the last one')

        check(waitFor(1500, function() return radar:BeenDestroyed() end), 'the radar upgraded')
        local radar2 = at(categories.ueb3201, 470, 600)
        guards(radarEarly, radar2, 'the radar\'s engineer')
        check(waitFor(5, function() return radarLate:GetGuardedUnit() == nil end), 'the radar\'s late guard ends')

        -- The assisting factory upgraded: still assisting. Then its lead does.
        IssueGuard({ acu }, helper)
        check(waitFor(3000, function() return helper:BeenDestroyed() end), 'the assisting factory upgraded')
        local assister = lead:GetGuards()[1]
        check(assister ~= nil and assister.UnitId == 'ueb0201', 'the upgraded factory still assists')
        IssueUpgrade({ lead }, 'ueb0201')
        IssueGuard({ acu }, lead)
        check(waitFor(3000, function() return lead:BeenDestroyed() end), 'the assisted factory upgraded')
        IssueBuildFactory({ at(categories.ueb0201, 400, 640) }, 'uel0201', 20)
        if assister then
            local target = assister:GetGuardedUnit()
            check(target ~= nil and not target:BeenDestroyed() and target.UnitId == 'ueb0201', 'the assisting factory assists the upgraded one')
            check(waitFor(300, function() return assister:IsUnitState('Building') end), 'and builds from its queue')
        end
        note('done at tick ' .. GetGameTick())
    end)
    if not ok then check(false, tostring(err)) end
    ScenarioResult.done = true
end)
