-- Scenario test (tests/scenarios.rs): an attack order is in range only once its
-- weapon's whole range test passes (moho's attack task, MohoEngine.dll
-- 0x101df700: `MinRadius`, the heading arc, the height limit, enabled), and the
-- unit does what it takes to get there (issue #310: units went to the target
-- and did nothing):
--   A a Lobo (`uel0103`, MinRadius 5, MaxRadius 30) ordered onto a generator 3
--     away backs off out of its MinRadius, stops and shells it;
--   B an MML (`ual0111`, MinRadius 15, MaxRadius 65, body-slaved, heading arc
--     60) ordered onto one 8 away backs off out of its MinRadius and fires;
--   (real game, `probe_attackstand`: the Lobo stops at 7.3 and fires at 7.3,
--   the MML fires at 17.9 and stops at 16.8)
--   C a Fatboy (`uel0401`, `AttackAngle` 20) ordered onto a tank 35 away at
--     105 degrees off its nose on the left, outside its first weapon's
--     heading arc (`RightTurret01`, 75 +-120, not slaved): it turns, and that
--     turret fires on it.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local fmt = string.format
ForkThread(function()
    WaitTicks(2)
    local function make(bp, army, x, z, heading)
        local u = CreateUnitHPR(bp, army, x, GetTerrainHeight(x, z), z, 0, heading or 0, 0)
        u:SetMaxHealth(1000000) u:SetHealth(nil, 1000000)
        if army == 'ARMY_2' then u:SetFireState(1) end
        return u
    end
    local function dist(a, b)
        local p, q = a:GetPosition(), b:GetPosition()
        return math.sqrt((p[1] - q[1]) * (p[1] - q[1]) + (p[3] - q[3]) * (p[3] - q[3]))
    end
    -- Counts each weapon's shots at the lane's target, with the distance at
    -- the first.
    local function lane(name, u, target)
        local l = { name = name, u = u, target = target, fires = {}, first = {} }
        for i = 1, u:GetWeaponCount() do
            local w = u:GetWeapon(i)
            local label = w:GetBlueprint().Label
            local hooked
            hooked = function(self)
                if self:GetCurrentTarget() == target then
                    l.fires[label] = (l.fires[label] or 0) + 1
                    l.first[label] = l.first[label] or dist(u, target)
                end
                self.OnFire = nil
                self:OnFire()
                self.OnFire = hooked
            end
            w.OnFire = hooked
        end
        IssueAttack({ u }, target)
        return l
    end
    local la = lane('A', make('uel0103', 'ARMY_1', 388, 590, -math.pi / 2), make('ueb1101', 'ARMY_2', 385, 590))
    local lb = lane('B', make('ual0111', 'ARMY_1', 393, 620, -math.pi / 2), make('ueb1101', 'ARMY_2', 385, 620))
    local a = math.rad(-105)
    local lc = lane('C', make('uel0401', 'ARMY_1', 415, 655, 0), make('uel0201', 'ARMY_2', 415 + 35 * math.sin(a), 655 + 35 * math.cos(a)))
    WaitTicks(400)
    for _, l in { la, lb, lc } do
        local parts = {}
        for label, n in l.fires do table.insert(parts, fmt('%s %d (first at %.1f)', label, n, l.first[label])) end
        note(fmt('%s: %.1f from the target; %s', l.name, dist(l.u, l.target), table.concat(parts, ', ')))
    end
    local function fired(l, label, min, max)
        local n = l.fires[label] or 0
        check(n > 0, fmt('%s: %s never fired on the ordered target (%.1f from it)', l.name, label, dist(l.u, l.target)))
        if n > 0 and min then check(l.first[label] > min and l.first[label] < max, fmt('%s: %s first fired at %.1f, not between %d and %d', l.name, label, l.first[label], min, max)) end
    end
    -- Backed off just out of MinRadius, braking once the range test passes
    -- (not out to FAF's GuardScanRadius, 1.1 x MaxRadius).
    fired(la, la.u:GetWeapon(1):GetBlueprint().Label, 5, 10)
    fired(lb, lb.u:GetWeapon(1):GetBlueprint().Label, 15, 20)
    fired(lc, 'RightTurret01')
    ScenarioResult.done = true
end)
