-- Visual check for mod shaders (docs/guides/mod-shaders.md): UEF tech 1 tanks of four armies.
-- With the example mod on they draw with its ExampleHologram technique; without it, as usual.
-- cargo run -- --no-ai --vault dev/vault --mod 7b1d2c4e-shader-example --script dev/scenes/visual/mod_shader.lua --camera 400,600,12
ForkThread(function()
    WaitTicks(2)
    for a = 1, 4 do
        for n = 1, 2 do
            local x, z = 394 + a * 2.5, 597 + n * 2.5
            local unit = CreateUnitHPR('uel0201', 'ARMY_' .. a, x, GetTerrainHeight(x, z), z, 0, math.pi * 0.75, 0)
            -- Hold fire: the armies are enemies.
            unit:SetFireState(1)
        end
    end
end)
