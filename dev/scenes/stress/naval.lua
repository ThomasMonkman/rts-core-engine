-- Naval stress for the water's costs (refraction copy, unit reflections):
-- up to 2,000 ships of the four factions, T1 to T3, in a grid over Seton's
-- Clutch's open water (at least 4 deep), holding still. Timed by the
-- `frame_cost_water` render test; to look at it:
-- cargo run --release -- --no-ai --no-audio --script dev/scenes/stress/naval.lua --camera 512,700,300
local ships = {
    'ues0103', 'ues0201', 'ues0202', 'ues0302', 'urs0103', 'urs0201', 'urs0202', 'urs0302',
    'uas0103', 'uas0201', 'uas0202', 'uas0302', 'xss0103', 'xss0201', 'xss0202', 'xss0302',
}
local armies = ListArmies()
local placed, limit = 0, 2000
for z = 420, 1000, 10 do
    for x = 300, 900, 10 do
        if placed < limit and GetSurfaceHeight(x, z) - GetTerrainHeight(x, z) >= 4 then
            local id = ships[math.mod(placed, table.getn(ships)) + 1]
            -- (A ship that doesn't fit beside its neighbours is left out.)
            local ok, u = pcall(CreateUnitHPR, id, armies[math.mod(placed, table.getn(armies)) + 1], x, GetSurfaceHeight(x, z), z, 0, math.mod(placed, 7), 0)
            if ok and u then
                placed = placed + 1
                u:SetFireState(1)
            end
        end
    end
end
LOG('naval stress: ' .. placed .. ' ships')
