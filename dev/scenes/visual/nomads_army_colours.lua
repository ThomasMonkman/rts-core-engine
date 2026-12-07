-- Visual check for Nomads' army-coloured effects (its particle.fx: docs/architecture/rendering.md):
-- phase ray beams, dark matter trails and muzzle / impact emitters, four armies in two fights.
-- Each army's effects take its own colour. Needs the Nomads featured mod (its init file as --fa):
-- cargo run -- --fa <nomads init> --no-ai --script dev/scenes/visual/nomads_army_colours.lua --camera 405,605,60
ForkThread(function()
    WaitTicks(2)
    local function at(bp, army, x, z, yaw)
        local unit = CreateUnitHPR(bp, 'ARMY_' .. army, x, GetTerrainHeight(x, z), z, 0, yaw, 0)
        -- Tough enough to keep firing while you look.
        unit:SetMaxHealth(1000000)
        unit:SetHealth(unit, 1000000)
        return unit
    end
    -- Armies 1 and 2 face each other across x; 3 and 4 the same, further down the map.
    for pair = 0, 1 do
        local z = 595 + pair * 22
        for side = 0, 1 do
            local army = pair * 2 + side + 1
            local x = 392 + side * 26
            local yaw = side == 0 and math.pi * 0.5 or -math.pi * 0.5
            at('xnl0402', army, x, z, yaw)
            at('xnl0203', army, x, z + 6, yaw)
            at('xnl0203', army, x, z + 9, yaw)
            at('xnl0106', army, x + (side == 0 and 4 or -4), z + 12, yaw)
            at('xna0105', army, x, z - 6, yaw)
        end
    end
end)
