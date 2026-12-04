-- Scenario test (tests/scenarios.rs): a factory that rolls its unit off
-- with a plain IssueMove, as the base game's scripts do
-- (`FactoryUnit.RollOffUnit`; LOUD's still do. FAF calls
-- IssueMoveOffFactory). The real game takes the order while the unit is
-- still attached to the factory, and the tank comes down the factory's
-- `Physics.RaisedPlatforms` ramp as it drives out, whatever the order
-- (dev/probes probe_plainrolloff: 0.5 up on the pad, 0.41 at 0.88 from the
-- centre, 0.24 at 1.68, 0.04 at 2.41, on the ground from 2.7).
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
ForkThread(function()
    WaitTicks(2)
    local b = ArmyBrains[1]
    b:__engine_SetStorage('MASS', 50000) b:__engine_SetStorage('ENERGY', 500000)
    b:GiveResource('MASS', 50000) b:GiveResource('ENERGY', 500000)
    -- FAF's factories call this global for the roll-off.
    local faf = IssueToUnitMoveOffFactory
    local plain = 0
    rawset(_G, 'IssueToUnitMoveOffFactory', function(unit, position)
        plain = plain + 1
        return IssueMove({ unit }, position)
    end)
    local factory = CreateUnitHPR('ueb0101', 'ARMY_1', 400, GetTerrainHeight(400, 600), 600, 0, 0, 0)
    IssueBuildFactory({ factory }, 'uel0201', 2)
    local tank, top, mid, far
    local worst_drop, last_y = 0, nil
    local tanks = 0
    for _ = 1, 600 do
        WaitTicks(1)
        tanks = 0
        for _, u in b:GetListOfUnits(categories.uel0201, false) or {} do
            if u:GetFractionComplete() >= 1 then
                tanks = tanks + 1
                tank = tank or u
            end
        end
        if tank and not tank.Dead then
            local p = tank:GetPosition()
            -- Height by where it is on the ramp (pad to x 1.1, ramp to 0 at x 2;
            -- a tank's corners are 0.5 out).
            local dx, up = math.abs(p[1] - 400), p[2] - GetTerrainHeight(p[1], p[3])
            if dx > 0.8 and dx < 1.0 and math.abs(p[3] - 600) < 1 then mid = up end
            if dx > 2.6 then far = math.max(far or 0, up) end
            top = top or (p[2] - GetTerrainHeight(p[1], p[3]))
            if last_y then worst_drop = math.max(worst_drop, last_y - p[2]) end
            last_y = p[2]
        end
        if tanks >= 2 then break end
    end
    rawset(_G, 'IssueToUnitMoveOffFactory', faf)
    check(plain >= 1, 'the roll-off went through the plain move')
    check(tank ~= nil, 'the factory finished a tank')
    if tank then
        local p = tank:GetPosition()
        note(string.format('tank at %.1f, %.1f (factory 400, 600), built %.2f above the ground, largest one-tick drop %.2f', p[1], p[3], top or 0, worst_drop))
        check((top or 0) > 0.2, 'it was built on the raised pad')
        check(math.abs(p[1] - 400) > 2.5 or math.abs(p[3] - 600) > 2.5, 'the tank rolled off the factory')
        check(worst_drop < 0.3, 'the tank came down off the pad gradually')
        check(mid == nil or (mid > 0.3 and mid < 0.5), string.format('part way down the ramp 0.9 from the centre: %.2f', mid or -1))
        check((far or 0) < 0.06, string.format('on the ground past the ramp: %.2f', far or -1))
        check(math.abs(p[2] - GetTerrainHeight(p[1], p[3])) < 0.05, 'and ended on the ground')
    end
    check(tanks >= 2, 'the factory went on to build the second tank')
    ScenarioResult.done = true
end)
