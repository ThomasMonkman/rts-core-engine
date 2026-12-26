-- Visual check for FAF's water tint on meshes (`ApplyWaterColor`): one
-- submarine and one sea-floor structure of each faction, and a wreck, in
-- open water. What's under the surface takes the water's colour with depth.
-- cargo run -- --no-ai --no-audio --script dev/scenes/visual/submerged.lua --camera 512,700,40 --screenshot sub.png --screenshot-tick 60
ForkThread(function()
    WaitTicks(2)
    local army = ListArmies()[1]
    local rows = {
        { 'ues0203', 'urs0203', 'uas0203', 'xss0203' },
        { 'ueb2109', 'urb2109', 'uab2109', 'xsb2109' },
        { 'ues0304', 'urs0304', 'uas0304', 'xss0304' },
    }
    for r, row in rows do
        for c, id in row do
            local x, z = 496 + c * 7, 690 + r * 7
            local u = CreateUnitHPR(id, army, x, GetTerrainHeight(x, z), z, 0, 0, 0)
            if r == 3 and c == 1 then u:Kill() end
        end
    end
end)
