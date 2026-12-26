-- Visual check for what the water reflects (`water2.fx`'s unit reflections):
-- a battleship of each faction and a shore structure, seen low across the
-- water so each hull's mirror image lies on the surface toward the camera.
-- (High Fidelity only: `graphics_Fidelity 2`.)
-- cargo run -- --no-ai --no-audio --script dev/scenes/visual/water_reflections.lua --camera 512,712,30
ForkThread(function()
    WaitTicks(2)
    local army = ListArmies()[1]
    for c, id in { 'ues0302', 'urs0302', 'uas0302', 'xss0302' } do
        local x, z = 488 + c * 10, 700
        CreateUnitHPR(id, army, x, GetTerrainHeight(x, z), z, 0, 0.6, 0)
    end
end)
