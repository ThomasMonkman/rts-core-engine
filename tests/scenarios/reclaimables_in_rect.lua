-- Scenario test (tests/scenarios.rs): GetReclaimablesInRect over Seton's
-- Clutch's pines lists the tree groups the real game does
-- (dev/probes probe_reclaimrect, FAF): 20 groups, among them ones whose
-- boxes reach the rect only once turned, and none from the cells at x 424
-- or z 620 that the rect's end leaves out. Compared as a set: the real
-- game's order isn't id order.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local expected = {
    { "pine06_big_groupa", 355.70, 621.76 },
    { "pine06_big_groupb", 357.99, 610.43 },
    { "pine06_big_groupa", 358.00, 590.94 },
    { "pine06_big_groupa", 358.09, 601.29 },
    { "pine06_big_groupa", 358.36, 617.31 },
    { "pine06_groupa", 358.59, 613.79 },
    { "pine06_big_groupa", 360.85, 593.81 },
    { "pine06_groupa", 361.57, 608.22 },
    { "pine06_groupa", 362.51, 596.84 },
    { "pine06_big_groupa", 364.26, 588.75 },
    { "pine06_groupa", 365.38, 586.90 },
    { "pine07_groupa", 370.92, 587.93 },
    { "pine06_big_groupb", 372.01, 598.63 },
    { "pine06_groupa", 374.79, 603.11 },
    { "pine07_groupa", 375.63, 585.20 },
    { "pine06_big_groupa", 377.98, 603.19 },
    { "pine06_big_groupa", 381.15, 599.87 },
    { "pine06_big_groupa", 417.69, 613.64 },
    { "pine06_big_groupa", 418.75, 596.22 },
    { "pine07_groupb", 421.15, 618.21 },
}
ForkThread(function()
    WaitTicks(1)
    local found = {}
    for _, r in GetReclaimablesInRect(Rect(360, 590, 420, 620)) or {} do
        local p = r:GetPosition()
        table.insert(found, { r.Blueprint.BlueprintId, p[1], p[3] })
    end
    check(table.getn(found) == table.getn(expected), string.format('%d props listed, the real game lists %d', table.getn(found), table.getn(expected)))
    local function take(list, bp, x, z)
        for i, f in list do
            if string.find(string.lower(f[1]), '/groups/' .. bp .. '_prop.bp', 1, true) and math.abs(f[2] - x) < 0.05 and math.abs(f[3] - z) < 0.05 then
                table.remove(list, i)
                return true
            end
        end
        return false
    end
    for _, e in expected do
        check(take(found, e[1], e[2], e[3]), string.format('%s at %.2f, %.2f not listed', e[1], e[2], e[3]))
    end
    for _, f in found do
        check(false, string.format('%s at %.2f, %.2f listed, the real game does not', f[1], f[2], f[3]))
    end
    ScenarioResult.done = true
end)
