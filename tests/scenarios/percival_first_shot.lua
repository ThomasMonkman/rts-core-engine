-- Render test (`first_muzzle_flash_sits_on_the_turned_muzzle`): a Percival
-- facing south and, a moment later, a target to its east that takes no
-- damage, so its turret turns a quarter circle before its first shot.
ForkThread(function()
    WaitTicks(2)
    local cx, cz = 420, 600
    local percival = CreateUnitHPR('xel0305', 'ARMY_1', cx, GetTerrainHeight(cx, cz), cz, 0, 0, 0)
    IssueStop({ percival })
    WaitTicks(10)
    local target = CreateUnitHPR('uel0105', 'ARMY_2', cx + 24, GetTerrainHeight(cx + 24, cz), cz, 0, 0, 0)
    target:SetCanTakeDamage(false)
end)
