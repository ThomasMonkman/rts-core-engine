-- Scenario test (tests/scenarios.rs): a unit whose script can't be loaded (a
-- mod's hook importing a file that isn't there) or doesn't define its class
-- is a plain FAF `Unit`, as moho falls back to (MohoEngine.dll 0x1025bf00):
-- it is built, takes damage, dies and goes. Without the fallback the
-- engineer's launcher was left with no script object: 1 health, on the map
-- and in the unit count until the end of the game, with nothing able to hit
-- it. Projectiles fall back the same way.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local launcher = '/units/urb2305/urb2305_script.lua'
local function at(bp, army, x, z) return CreateUnitHPR(bp, army, x, GetTerrainHeight(x, z), z, 0, 0, 0) end

ForkThread(function()
    WaitTicks(2)
    local brain = ArmyBrains[1]
    brain:__engine_SetStorage('MASS', 1000000) brain:__engine_SetStorage('ENERGY', 100000000)
    brain:GiveResource('MASS', 1000000) brain:GiveResource('ENERGY', 100000000)

    -- A module that loads but has no `TypeClass`: what the launcher's import
    -- finds. (`import` returns whatever `__modules` holds.)
    local modules = __modules
    modules[launcher] = { __moduleinfo = { name = launcher, used_by = {} } }

    local foe = at('uel0001', 'ARMY_2', 100, 100)
    local eng = at('url0309', 'ARMY_1', 400, 612)
    eng:SetBuildRate(3000)
    local before = GetArmyUnitCostTotal(1)
    IssueBuildMobile({ eng }, { 403.5, GetTerrainHeight(403.5, 600.5), 600.5 }, 'urb2305', {})
    WaitTicks(100)
    local built = brain:GetListOfUnits(categories.urb2305, false)[1]
    check(built ~= nil, 'the launcher with a broken script has a script object')
    if built then
        check(built:GetFractionComplete() == 1, 'the engineer finished it: ' .. built:GetFractionComplete())
        check(table.getn(eng:GetCommandQueue()) == 0, 'and its order is done')
        Damage(foe, built:GetPosition(), built, 1000000, 'Normal')
        check(built.Dead == true, 'lethal damage kills it')
        WaitTicks(60)
        check(IsDestroyed(built), 'and it goes')
    end
    check(GetArmyUnitCostTotal(1) == before, 'nothing left in the unit count: ' .. GetArmyUnitCostTotal(1) .. ' / ' .. before)

    -- One a script makes, too.
    local ok, made = pcall(at, 'urb2305', 'ARMY_1', 420, 600)
    check(ok and made and made.UnitId == 'urb2305', 'CreateUnitHPR makes it: ' .. tostring(made))
    modules[launcher] = nil

    -- A projectile.
    local shell = '/projectiles/tdfgauss01/tdfgauss01_script.lua'
    modules[shell] = { __moduleinfo = { name = shell, used_by = {} } }
    local ok2, proj = pcall(foe.CreateProjectile, foe, '/projectiles/TDFGauss01/TDFGauss01_proj.bp', 0, 5, 0, 0, 0, 1)
    check(ok2 and proj and proj.OnImpact ~= nil, 'a projectile gets the base class: ' .. tostring(proj))
    modules[shell] = nil

    ScenarioResult.done = true
end)
