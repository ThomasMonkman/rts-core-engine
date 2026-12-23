-- Scenario test (tests/scenarios.rs): a crowd that has got where it was sent
-- stays still.
--   W 40 Cybran frigates sent to one point with a plain move: boxed in by
--     their neighbours, some used to be shoved back and forth half a unit a
--     tick for good.
--   G 40 idle Wailers (`xra0305`) over deep water, an interceptor circling
--     in reach of their anti-air missiles but not of their guns (the only
--     weapon with `AutoInitiateAttackCommand`): they fire from where they
--     are. They used to sway about after it.
-- Then a frigate still gets through the settled crowd, and an idle Wailer
-- whose guns find a target still goes for it.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local fmt = string.format
local GX, GZ = 250, 320

local function make(bp, army, x, z, up)
    return CreateUnitHPR(bp, army, x, GetSurfaceHeight(x, z) + (up or 0), z, 0, 0, 0)
end
local function block(bp, x, z, gap, up)
    local units = {}
    for i = 0, 39 do
        table.insert(units, make(bp, 'ARMY_1', x + (math.mod(i, 7) - 3) * gap, z + (math.floor(i / 7) - 3) * gap, up))
    end
    return units
end
-- Over `ticks`: how many units moved at all, how many turned, and the most one
-- did of each in a tick.
local function watch(units, ticks)
    local was, moved, turned, step, turn = {}, {}, {}, 0, 0
    for t = 0, ticks do
        for i, u in units do
            local p, h = u:GetPosition(), u:GetHeading()
            local w = was[i]
            if w then
                local d, a = VDist2(p[1], p[3], w[1], w[2]), math.abs(h - w[3])
                a = math.min(a, 2 * math.pi - a)
                if d > 0.01 then moved[i] = true end
                if a > 0.005 then turned[i] = true end
                step, turn = math.max(step, d), math.max(turn, a)
            end
            was[i] = { p[1], p[3], h }
        end
        WaitTicks(1)
    end
    return table.getsize(moved), table.getsize(turned), step, turn
end

ForkThread(function()
    WaitTicks(2)
    local wailers = block('xra0305', GX, GZ, 5, 10)
    WaitTicks(60)
    local plane = make('uaa0102', 'ARMY_2', GX + 33, GZ, 20)
    plane:SetCanTakeDamage(false)
    plane:SetFireState(1)
    for _, u in wailers do u:SetCanTakeDamage(false) end
    for _ = 1, 20 do
        for a = 0, 3 do
            local x, z = GX + 33 + 6 * math.cos(a * math.pi / 2), GZ + 6 * math.sin(a * math.pi / 2)
            IssueMove({ plane }, Vector(x, GetSurfaceHeight(x, z), z))
        end
    end
    local fired = 0
    for _ = 1, 10 do
        for _, u in wailers do if u:GetWeapon(2):WeaponHasTarget() or u:GetWeapon(1):WeaponHasTarget() then fired = fired + 1 end end
        WaitTicks(2)
    end
    local n, turned, step, turn = watch(wailers, 100)
    note(fmt('Wailers: %d moved, %d turned, at most %.3f and %.3f rad a tick; %d with a target', n, turned, step, turn, fired))
    check(fired > 0, 'the plane is in reach of some of the missiles')
    check(n == 0, fmt('idle gunships hold their places while their missiles fire (%d moved, up to %.2f a tick)', n, step))
    -- (The missiles are slaved to the body, 175 degrees either way: one with
    -- the plane right behind it turns to it.)
    check(turned < 10, fmt('and few turn (%d)', turned))
    plane:Destroy()

    local tank = make('uas0103', 'ARMY_2', GX + 36, GZ)
    tank:SetCanTakeDamage(false)
    tank:SetFireState(1)
    WaitTicks(60)
    local attacking = 0
    for _, u in wailers do if table.getn(u:GetCommandQueue()) > 0 then attacking = attacking + 1 end end
    check(attacking > 0, 'an idle gunship goes for what its guns find')

    tank:Destroy()
    for _, u in wailers do u:Destroy() end

    -- Out of the way of the goal, so they arrive as a column.
    local ships = block('urs0103', GX - 22, GZ, 3)
    local goal = Vector(GX + 8, GetSurfaceHeight(GX + 8, GZ), GZ)
    WaitTicks(5)
    IssueMove(ships, goal)
    WaitTicks(600)
    local waiting, far = 0, 0
    for _, u in ships do
        if table.getn(u:GetCommandQueue()) > 0 then waiting = waiting + 1 end
        local p = u:GetPosition()
        far = math.max(far, VDist2(p[1], p[3], goal[1], goal[3]))
    end
    check(waiting == 0, fmt('every frigate finished its move (%d left)', waiting))
    n, turned, step, turn = watch(ships, 100)
    note(fmt('frigates: %d moved, %d turned, at most %.3f and %.3f rad a tick; furthest %.1f from the goal', n, turned, step, turn, far))
    check(n == 0 and turned == 0, fmt('the frigates stay still once there (%d moved, up to %.2f a tick; %d turned)', n, step, turned))
    -- (6 long each, they stop a body behind those already there.)
    check(far < 45, fmt('gathered round the goal (furthest %.1f)', far))

    local x = GX - 26
    local through = make('urs0103', 'ARMY_1', x, GZ)
    IssueMove({ through }, Vector(GX + 38, GetSurfaceHeight(GX + 38, GZ), GZ))
    WaitTicks(250)
    local p = through:GetPosition()
    note(fmt('through the crowd: %.1f from its goal', VDist2(p[1], p[3], GX + 38, GZ)))
    check(VDist2(p[1], p[3], GX + 38, GZ) < 1.5, 'a frigate gets through the settled crowd')
    n, turned, step = watch(ships, 60)
    check(n == 0 and turned == 0, fmt('and the crowd is still again (%d moved, up to %.2f a tick)', n, step))
    ScenarioResult.done = true
end)
