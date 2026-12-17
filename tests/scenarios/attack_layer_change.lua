-- Scenario test (tests/scenarios.rs): an attack order on a unit that moves
-- where the attacker's weapons can't reach it (issue #310: units that
-- follow a target and never engage it).
--   A a tank (`uel0201`, fire layers Land|Water|Seabed) ordered onto a
--     surfaced submarine (`urs0203`) by the shore: it shoots it; the sub
--     dives (layer Sub): no weapon of the tank can attack it now, and the
--     order ends. Moho's attack task (`CUnitAttackTargetTask` update,
--     MohoEngine.dll 0x101df73a..0x101df7f3) ends on any tick its
--     attacker's `GetTargetWeapon(target)` finds no weapon, for a plain
--     attack order and a formation attack alike (FAF probe
--     `probe_attackend`: both end on the tick the sub reaches `Sub`).
--   C the same as A with `IssueFormAttack`: it ends too.
--   B a tank ordered onto an amphibious tank (`url0203`) that drives into
--     the sea: on the seabed it's still in the tank's fire layers, so the
--     order stands; the tank waits on the shore and fires while the target
--     is in range.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local fmt = string.format
ForkThread(function()
    WaitTicks(2)
    local function make(bp, army, x, z)
        local y = math.max(GetSurfaceHeight(x, z), GetTerrainHeight(x, z))
        local u = CreateUnitHPR(bp, army, x, y, z, 0, math.pi / 2, 0)
        u:SetMaxHealth(1000000) u:SetHealth(nil, 1000000)
        return u
    end
    local function queued(u) return table.getn(u:GetCommandQueue()) end
    local function fires(u)
        local n = { count = 0 }
        local w = u:GetWeapon(1)
        local f = w.OnFire
        w.OnFire = function(self, a, b, c)
            n.count = n.count + 1
            return f(self, a, b, c)
        end
        return n
    end

    -- A: the sub dives under the attack.
    local tankA = make('uel0201', 'ARMY_1', 405, 640)
    local sub = make('urs0203', 'ARMY_2', 444, 640)
    sub:SetFireState(1)
    local firedA = fires(tankA)
    local tankC = make('uel0201', 'ARMY_1', 405, 648)
    -- B: the amphibious tank drives out to sea.
    -- (A sub starts submerged: surface it first.)
    IssueDive({ sub })
    for _ = 1, 150 do
        if sub:GetCurrentLayer() == 'Water' and not sub:IsUnitState('MovingUp') then break end
        WaitTicks(1)
    end
    check(sub:GetCurrentLayer() == 'Water', 'A: the sub surfaced: ' .. tostring(sub:GetCurrentLayer()))
    local tankB = make('uel0201', 'ARMY_1', 415, 585)
    local amph = make('url0203', 'ARMY_2', 440, 585)
    amph:SetFireState(1)
    local firedB = fires(tankB)
    IssueAttack({ tankA }, sub)
    IssueFormAttack({ tankC }, sub, 'AttackFormation', 0)
    IssueAttack({ tankB }, amph)
    WaitTicks(100)
    local function d2(a, b) local p, q = a:GetPosition(), b:GetPosition() return math.sqrt((p[1] - q[1]) * (p[1] - q[1]) + (p[3] - q[3]) * (p[3] - q[3])) end
    note(fmt('A: %d shots at the surfaced sub, %.1f away', firedA.count, d2(tankA, sub)))
    check(firedA.count > 0, 'A: the tank shoots the surfaced sub')
    check(queued(tankA) == 1, 'A: the attack order stands while the sub is surfaced')
    check(queued(tankC) == 1, 'C: the formation attack stands while the sub is surfaced')
    note(fmt('B: %d shots before the target drives off', firedB.count))
    check(firedB.count > 0, 'B: the tank shoots the amphibious tank on land')

    IssueDive({ sub })
    IssueMove({ amph }, { 505, GetTerrainHeight(505, 585), 585 })
    local dived, ended, endedC
    local firedB0 = firedB.count
    for t = 1, 140 do
        WaitTicks(1)
        if not dived and sub:GetCurrentLayer() == 'Sub' then dived = t end
        if dived and not ended and queued(tankA) == 0 then ended = t end
        if dived and not endedC and queued(tankC) == 0 then endedC = t end
    end
    note(fmt('A: sub in the Sub layer at T+%s, the attack ended at T+%s', tostring(dived), tostring(ended)))
    check(dived ~= nil, 'A: the sub dives')
    check(ended ~= nil and dived ~= nil and ended - dived <= 2, 'A: the attack ends once no weapon can attack the dived sub')
    note(fmt('C: the formation attack ended at T+%s', tostring(endedC)))
    check(endedC ~= nil and dived ~= nil and endedC - dived <= 2, 'C: the formation attack ends the same way')
    local firedA0 = firedA.count
    WaitTicks(20)
    check(firedA.count == firedA0, 'A: no shots at the dived sub')

    note(fmt('B: target at %.1f, %.1f', amph:GetPosition()[1], amph:GetPosition()[3]))
    note(fmt('B: target in layer %s, %d more shots; order queued: %d', tostring(amph:GetCurrentLayer()), firedB.count - firedB0, queued(tankB)))
    check(amph:GetCurrentLayer() == 'Seabed', 'B: the amphibious tank is on the seabed: ' .. tostring(amph:GetCurrentLayer()))
    check(queued(tankB) == 1, 'B: the attack stands: the seabed is in the tank\'s fire layers')
    local p = tankB:GetPosition()
    check(GetTerrainHeight(p[1], p[3]) >= GetSurfaceHeight(p[1], p[3]), fmt('B: the tank stays on land (%.1f, %.1f)', p[1], p[3]))
    ScenarioResult.done = true
end)
