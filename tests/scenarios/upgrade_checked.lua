-- Scenario test (tests/scenarios.rs): an `Upgrade` order is taken only for
-- the unit's own upgrade (FAF's rule, `StructureUnit.OnStartBuild`:
-- `UpgradesFrom` / `UpgradesFromBase`) that it can build. Anything else was
-- built in place on top of the unit, and FAF's script, not taking it for an
-- upgrade, never removed the old one: two factories on one spot (#189).
-- The blueprints are edited here as a mod would (`UpgradesFrom` cleared),
-- so the factory can still build what is no longer its upgrade.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function ground(x, z) return GetTerrainHeight(x, z) end
ForkThread(function()
    local ok, err = pcall(function()
        WaitTicks(2)
        local b = ArmyBrains[1]
        b:__engine_SetStorage('MASS', 50000) b:__engine_SetStorage('ENERGY', 500000)
        b:GiveResource('MASS', 50000) b:GiveResource('ENERGY', 500000)
        local function count(id) return table.getn(b:GetListOfUnits(categories[id], false) or {}) end
        local function queued(u) return table.getn(u:GetCommandQueue() or {}) end
        -- Valid upgrades: by `UpgradesFrom` (an extractor) and, with the T2
        -- HQ's `UpgradesFrom` cleared, by `UpgradesFromBase` alone.
        local mex = CreateUnitHPR('ueb1103', 'ARMY_1', 400, ground(400, 600), 600, 0, 0, 0)
        local base = CreateUnitHPR('ueb0101', 'ARMY_1', 420, ground(420, 600), 600, 0, 0, 0)
        -- Not upgrades: a T1 radar told to "upgrade" to the T2 radar once
        -- that isn't its upgrade any more (it can still build it), and an
        -- engineer told to upgrade into a power generator.
        local radar = CreateUnitHPR('ueb3101', 'ARMY_1', 380, ground(380, 600), 600, 0, 0, 0)
        local eng = CreateUnitHPR('uel0105', 'ARMY_1', 380, ground(380, 620), 620, 0, 0, 0)
        -- The backstop: an upgrade valid when queued (behind a tank) that
        -- isn't by the time it comes up is dropped there.
        local late = CreateUnitHPR('ueb0101', 'ARMY_1', 420, ground(420, 640), 640, 0, 0, 0)
        WaitTicks(5)
        __blueprints.ueb0201.General.UpgradesFrom = 'none'
        __blueprints.ueb3201.General.UpgradesFrom = 'none'
        IssueBuildFactory({ late }, 'uel0101', 1)
        IssueUpgrade({ late }, 'ueb0201')
        check(queued(late) == 2, 'the factory upgrade queued behind the tank, queue ' .. queued(late))
        IssueUpgrade({ mex }, 'ueb1202')
        IssueUpgrade({ base }, 'ueb0201')
        IssueUpgrade({ radar }, 'ueb3201')
        IssueUpgrade({ eng }, 'ueb1101')
        check(queued(mex) == 1, 'the extractor takes its upgrade')
        check(queued(base) == 1, 'the factory takes an upgrade named by UpgradesFromBase alone')
        check(queued(radar) == 0, 'the radar refuses an upgrade to a blueprint that is not its upgrade, queue ' .. queued(radar))
        check(queued(eng) == 0, 'the engineer refuses an upgrade into a power generator, queue ' .. queued(eng))
        WaitTicks(10)
        check(not radar.UnitBeingBuilt and not radar:IsUnitState('Upgrading') and count('ueb3201') == 0, 'no T2 radar is started on top of the T1 radar')
        check(not eng.UnitBeingBuilt and count('ueb1101') == 0, 'no power generator is started on the engineer')
        check(mex:IsUnitState('Upgrading') and base:IsUnitState('Upgrading'), 'the valid upgrades are under way')
        -- Now not an upgrade of the T1 factory by any field.
        __blueprints.ueb0201.General.UpgradesFromBase = 'none'
        for _ = 1, 150 do
            WaitTicks(10)
            if mex:BeenDestroyed() and base:BeenDestroyed() and queued(late) == 0 then break end
        end
        check(mex:BeenDestroyed() and count('ueb1202') == 1, 'the extractor upgraded and the T1 is gone')
        check(base:BeenDestroyed() and count('ueb0201') == 1, 'the factory upgraded by UpgradesFromBase and the T1 is gone')
        check(not late:BeenDestroyed() and queued(late) == 0 and not late:IsUnitState('Upgrading') and count('ueb0201') == 1, 'the stale upgrade was dropped as it came up, the factory stays')
        check(not radar:BeenDestroyed() and not eng:BeenDestroyed(), 'the refused units are still there')
        note(string.format('T1 factories %d, T2 HQs %d, T2 radars %d', count('ueb0101'), count('ueb0201'), count('ueb3201')))
    end)
    if not ok then check(false, tostring(err)) end
    ScenarioResult.done = true
end)
