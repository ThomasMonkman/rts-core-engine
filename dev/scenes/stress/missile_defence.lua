-- Projectile stress: tactical missile salvos into a field of missile
-- defences. Army 1 holds a grid of every faction's tactical missile defence
-- (the Aeon one's flares and the Loyalists' redirectors are script spheres)
-- over power generators at the map's middle; army 2 rings it with every
-- faction's mobile missile launchers, which close in and fire the whole run.
-- Nothing dies (the defences take no damage, nor do the launchers), so the
-- anti-projectile weapons search the missiles in flight every tick: the
-- anti-missile target search at a late-game scale.
-- Run: ./target/release/rts-core-engine --headless --vault dev/vault --no-ai --armies 2 \
--        --map /maps/stress_16/stress_16_scenario.lua --script dev/scenes/stress/missile_defence.lua \
--        --ticks 1200
local CENTER = {2048, 2048}
-- Defences on a GRID x GRID lattice PITCH apart.
local GRID = rawget(_G, 'DefenceGrid') or 20
local PITCH = 8
local DEFENCES = {'ueb4201', 'uab4201', 'urb4201', 'xsb4201'}
-- Launchers per ring.
local RINGS = {
    {bp = 'uel0111', n = 400, gap = 40},
    {bp = 'url0111', n = 400, gap = 45},
    {bp = 'ual0111', n = 400, gap = 50},
    {bp = 'xsl0111', n = 400, gap = 55},
}
local LOYALISTS = rawget(_G, 'DefenceLoyalists') or 40

local function spawn(bp, army, x, z)
    local u = CreateUnitHPR(bp, army, x, GetTerrainHeight(x, z), z, 0, 0, 0)
    if u then u:SetCanTakeDamage(false) end
    return u
end

ForkThread(function()
    WaitTicks(1)
    local defender, attacker = ArmyBrains[1].Name, ArmyBrains[2].Name
    SetArmyUnitCap(1, 10000)
    SetArmyUnitCap(2, 10000)
    local half = (GRID - 1) / 2 * PITCH
    local n = 0
    for i = 0, GRID - 1 do
        for j = 0, GRID - 1 do
            local x, z = CENTER[1] - half + i * PITCH, CENTER[2] - half + j * PITCH
            -- Every other cell a defence, the rest power (their upkeep).
            if math.mod(i + j, 2) == 0 then
                if spawn(DEFENCES[math.mod(n, 4) + 1], defender, x, z) then n = n + 1 end
            else
                spawn('ueb1301', defender, x, z)
            end
        end
    end
    for k = 0, LOYALISTS - 1 do
        local a = 2 * math.pi * k / LOYALISTS
        spawn('url0303', defender, CENTER[1] + (half + 6) * math.cos(a), CENTER[2] + (half + 6) * math.sin(a))
    end
    local attackers = {}
    for _, ring in RINGS do
        local r = half + ring.gap + 20
        for k = 0, ring.n - 1 do
            local a = 2 * math.pi * k / ring.n
            local u = spawn(ring.bp, attacker, CENTER[1] + r * math.cos(a), CENTER[2] + r * math.sin(a))
            if u then table.insert(attackers, u) end
        end
    end
    -- In to the base: each stops at the first target in its range.
    IssueAggressiveMove(attackers, {CENTER[1], 0, CENTER[2]})
    LOG('stress: missile defence, ', n, ' defences, ', LOYALISTS, ' loyalists, ', table.getn(attackers), ' launchers')
end)
