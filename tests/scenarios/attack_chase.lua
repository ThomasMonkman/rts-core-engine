-- Scenario test (tests/scenarios.rs): attack orders on a moving target
-- (issue #310: units that don't follow their target).
--   S tanks (`uel0201`, 3.4, range 18) ordered onto a slower tank
--     (`uel0103`, 2.8) driving away: they keep up, close to range and keep
--     shooting it.
--   F the same tanks onto a faster scout (`uel0106`, 4.2) driving away: they
--     follow at full speed (no stalls) and fall behind only by the speed
--     difference.
--   M many tanks (24) onto one slower target at once: every one of them
--     follows (none stops and waits) and gets in range.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local fmt = string.format
ForkThread(function()
    WaitTicks(2)
    local function make(bp, army, x, z, heading)
        local u = CreateUnitHPR(bp, army, x, GetTerrainHeight(x, z), z, 0, heading or 0, 0)
        u:SetMaxHealth(1000000) u:SetHealth(nil, 1000000)
        return u
    end
    local function dist(a, b)
        local p, q = a:GetPosition(), b:GetPosition()
        local dx, dz = p[1] - q[1], p[3] - q[3]
        return math.sqrt(dx * dx + dz * dz)
    end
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
    local function speed(u)
        local x, y, z = u:GetVelocity()
        return math.sqrt(x * x + z * z) * 10
    end
    -- A target drives north along x from z 665 to 565 (land), hold fire.
    local function lane(bp, x, n, spacing)
        local target = make(bp, 'ARMY_2', x, 650)
        target:SetFireState(1)
        local tanks = {}
        for i = 1, n do
            local dx = ((i - 1) % 6 - 2.5) * spacing
            local dz = math.floor((i - 1) / 6) * spacing
            local t = make('uel0201', 'ARMY_1', x + dx, 662 + dz)
            tanks[i] = { u = t, fired = fires(t), stalls = 0, worst = 0, last = nil }
        end
        return { target = target, tanks = tanks }
    end
    local slow = lane('uel0103', 388, 2, 4)
    local fast = lane('uel0106', 408, 2, 4)
    WaitTicks(5)
    for _, l in { slow, fast } do
        local us = {}
        for _, t in l.tanks do table.insert(us, t.u) end
        IssueAttack(us, l.target)
    end
    WaitTicks(20)
    for _, l in { slow, fast } do
        local tx = l.target:GetPosition()[1]
        IssueMove({ l.target }, { tx, GetTerrainHeight(tx, 565), 565 })
    end
    -- Watch 70 ticks of the chase (the targets reach z 565 after ~30-40).
    local function watch(l, ticks, label)
        for _ = 1, ticks do
            WaitTicks(1)
            for _, t in l.tanks do
                local d = dist(t.u, l.target)
                t.worst = math.max(t.worst, d)
                -- A stall: out of range, target moving away, and stopped.
                if d > 18 and speed(l.target) > 0.5 and speed(t.u) < 0.5 then t.stalls = t.stalls + 1 end
            end
        end
        for i, t in l.tanks do
            note(fmt('%s tank %d: %d shots, worst distance %.1f, %d stalled ticks, now %.1f away', label, i, t.fired.count, t.worst, t.stalls, dist(t.u, l.target)))
        end
    end
    ForkThread(watch, fast, 60, 'F')
    watch(slow, 60, 'S')
    WaitTicks(2)
    for i, t in slow.tanks do
        check(t.stalls <= 3, fmt('S tank %d never stops while its target drives off (%d stalled ticks)', i, t.stalls))
        check(t.fired.count > 3, fmt('S tank %d keeps shooting the slower target: %d shots', i, t.fired.count))
        check(dist(t.u, slow.target) <= 20, fmt('S tank %d in range of the target at the end: %.1f', i, dist(t.u, slow.target)))
    end
    for i, t in fast.tanks do
        check(t.stalls <= 3, fmt('F tank %d never stops while its target drives off (%d stalled ticks)', i, t.stalls))
        check(dist(t.u, fast.target) <= 20, fmt('F tank %d catches up once the scout stops: %.1f', i, dist(t.u, fast.target)))
    end

    -- M: a crowd onto one target (the lanes above cleared away first).
    for _, l in { slow, fast } do
        l.target:Destroy()
        for _, t in l.tanks do t.u:Destroy() end
    end
    WaitTicks(2)
    local crowd = lane('uel0103', 400, 24, 3)
    WaitTicks(5)
    local us = {}
    for _, t in crowd.tanks do table.insert(us, t.u) end
    IssueAttack(us, crowd.target)
    WaitTicks(15)
    local tx = crowd.target:GetPosition()[1]
    IssueMove({ crowd.target }, { tx, GetTerrainHeight(tx, 615), 615 })
    watch(crowd, 60, 'M')
    WaitTicks(100)
    local stalled, out = 0, 0
    for _, t in crowd.tanks do
        if t.stalls > 3 then stalled = stalled + 1 end
        if dist(t.u, crowd.target) > 20 + 2 then
            out = out + 1
            local p = t.u:GetPosition()
            note(fmt('M: a tank %.1f away at (%.1f, %.1f), speed %.2f, %d shots, queue %d', dist(t.u, crowd.target), p[1], p[3], speed(t.u), t.fired.count, table.getn(t.u:GetCommandQueue())))
        end
    end
    note(fmt('M: %d of %d tanks stalled, %d more than 22 away at the end', stalled, table.getn(crowd.tanks), out))
    check(stalled == 0, fmt('M: no tank of the crowd stalls: %d did', stalled))
    check(out == 0, fmt('M: every tank of the crowd closes on the target: %d didn\'t', out))
    ScenarioResult.done = true
end)
