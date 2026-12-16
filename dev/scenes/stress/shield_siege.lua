-- Projectile stress: a shielded base under a ring of artillery. Army 1 holds
-- a grid of T2 and T3 shields over power generators (with Aeon tactical
-- missile defences among them, whose flares are script spheres) at the map's
-- middle; army 2 rings it with Lobos, missile launchers and T3 artillery,
-- which close in and fire at it the whole run. Neither side dies (the shields' health is
-- topped up, the attackers take no damage), so thousands of projectiles stay
-- in flight against a steady set of shield bubbles: the projectile step's
-- shield test and the anti-missile target search at a late-game scale.
-- Run: ./target/release/rts-core-engine --headless --vault dev/vault --no-ai --armies 2 \
--        --map /maps/stress_16/stress_16_scenario.lua --script dev/scenes/stress/shield_siege.lua \
--        --ticks 1200
local CENTER = {2048, 2048}
-- Shields on a GRID x GRID lattice PITCH apart, T3 and T2 alternating.
local GRID = rawget(_G, 'SiegeGrid') or 11
local PITCH = 22
-- Attackers per ring (Lobos close in, then missile launchers, then T3
-- artillery farthest out).
local RINGS = {
    {bp = 'uel0103', n = 900, gap = 20},
    {bp = 'uel0111', n = 400, gap = 50},
    {bp = 'xsl0111', n = 200, gap = 55},
    {bp = 'uel0304', n = 300, gap = 75},
}
local SetHealth = moho.entity_methods.SetHealth
local SetMaxHealth = moho.entity_methods.SetMaxHealth

local function spawn(bp, army, x, z)
    return CreateUnitHPR(bp, army, x, GetTerrainHeight(x, z), z, 0, 0, 0)
end

ForkThread(function()
    WaitTicks(1)
    local defender, attacker = ArmyBrains[1].Name, ArmyBrains[2].Name
    SetArmyUnitCap(1, 10000)
    SetArmyUnitCap(2, 10000)
    local half = (GRID - 1) / 2 * PITCH
    local shields, n = {}, 0
    for i = 0, GRID - 1 do
        for j = 0, GRID - 1 do
            local x, z = CENTER[1] - half + i * PITCH, CENTER[2] - half + j * PITCH
            local bp = math.mod(i + j, 2) == 0 and 'ueb4301' or 'ueb4202'
            local u = spawn(bp, defender, x, z)
            if u then table.insert(shields, u) end
            -- A power generator beside each (the shields' upkeep, and targets),
            -- and an Aeon TMD every few cells.
            spawn('ueb1301', defender, x + PITCH / 2, z)
            if math.mod(i * GRID + j, 4) == 0 then spawn('uab4201', defender, x, z + PITCH / 2) end
            n = n + 1
        end
    end
    local attackers = {}
    for _, ring in RINGS do
        local r = half + PITCH + ring.gap
        for k = 0, ring.n - 1 do
            local a = 2 * math.pi * k / ring.n
            local u = spawn(ring.bp, attacker, CENTER[1] + r * math.cos(a), CENTER[2] + r * math.sin(a))
            if u then
                u:SetCanTakeDamage(false)
                table.insert(attackers, u)
            end
        end
    end
    -- In to the base: each stops at the first target in its range.
    IssueAggressiveMove(attackers, {CENTER[1], 0, CENTER[2]})
    LOG('stress: shield siege, ', table.getn(shields), ' shields, ', table.getn(attackers), ' attackers')
    -- Keep every bubble up: a huge health, topped up each second.
    while true do
        WaitTicks(10)
        for _, u in shields do
            local s = not u.Dead and u.MyShield
            if s and not s:BeenDestroyed() then
                if s:GetMaxHealth() < 1e8 then SetMaxHealth(s, 1e8) end
                SetHealth(s, s, 1e8)
            end
        end
    end
end)
