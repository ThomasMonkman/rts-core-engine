-- Scenario test (tests/scenarios.rs): a transport picking units up sets down
-- over them and loads on the ground, as the real game's do (dev/probes
-- probe_mov_air TR1..TR3): it comes down to its TransportHoverHeight and
-- reads landed (OnLayerChange Air -> Land, OnMotionVertEventChange
-- Down -> Hover), the cargo attaches still in the Land layer, and on the
-- next tick it lifts off (Hover -> Up) with transport and cargo changing to
-- Air on that one tick, the transport first. Ours used to stay in the Air
-- layer and put each unit in the Air layer as it attached.
local function pos(e) local p = e:GetPosition() return Vector(p[1], p[2], p[3]) end
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local function ground(x, z) return GetTerrainHeight(x, z) end
ForkThread(function()
    local ok, err = pcall(function()
        WaitTicks(2)
        local t = CreateUnitHPR('uea0107', 'ARMY_1', 430, ground(430, 560) + 8, 560, 0, 0, 0)
        local tanks = {}
        for i = 1, 3 do table.insert(tanks, CreateUnitHPR('uel0201', 'ARMY_1', 398 + i * 3, ground(398 + i * 3, 560), 560, 0, 0, 0)) end
        WaitTicks(10)
        -- Every layer / vertical change and attach, in the order they run.
        local log = {}
        local function hook(u, name)
            local layer = u.OnLayerChange
            u.OnLayerChange = function(self, new, old)
                table.insert(log, { tick = GetGameTick(), who = name, what = 'layer', new = new, old = old, h = pos(self)[2] - ground(pos(self)[1], pos(self)[3]) })
                return layer(self, new, old)
            end
        end
        hook(t, 't')
        for i, u in tanks do hook(u, 'c' .. i) end
        local vert = t.OnMotionVertEventChange
        t.OnMotionVertEventChange = function(self, new, old)
            table.insert(log, { tick = GetGameTick(), who = 't', what = 'vert', new = new, old = old })
            return vert(self, new, old)
        end
        local attached = t.OnTransportAttach
        t.OnTransportAttach = function(self, bone, unit)
            table.insert(log, { tick = GetGameTick(), who = 't', what = 'attach', layer = unit:GetCurrentLayer(), tlayer = self:GetCurrentLayer() })
            return attached(self, bone, unit)
        end
        IssueTransportLoad(tanks, t)
        -- Then on to a drop, queued (the lift-off must not come early for it).
        IssueTransportUnload({ t }, { 460, 0, 560 })
        for _ = 1, 150 do
            if table.getn(t:GetCargo()) == 3 then break end
            WaitTicks(1)
        end
        check(table.getn(t:GetCargo()) == 3, 'three aboard: ' .. table.getn(t:GetCargo()))
        WaitTicks(5)
        local landed, hover, lift, up, attaches = nil, nil, nil, nil, {}
        local cargoAir = {}
        for i, e in log do
            if e.what == 'layer' and e.who == 't' and e.new == 'Land' and not landed then landed = i end
            if e.what == 'layer' and e.who == 't' and e.new == 'Air' and landed and not lift then lift = i end
            if e.what == 'vert' and e.new == 'Hover' then hover = e end
            if e.what == 'vert' and e.old == 'Hover' then up = e end
            if e.what == 'attach' then table.insert(attaches, e) end
            if e.what == 'layer' and e.who ~= 't' and e.new == 'Air' then cargoAir[e.who] = i end
            if e.what == 'layer' and e.who ~= 't' and e.new ~= 'Air' and e.tick <= (attaches[3] and attaches[3].tick or 1e9) then
                check(false, e.who .. ' changed layer to ' .. e.new .. ' before lift-off')
            end
        end
        check(landed ~= nil, 'the transport set down (Air -> Land)')
        check(table.getn(attaches) == 3, 'three attaches: ' .. table.getn(attaches))
        if not landed or table.getn(attaches) ~= 3 then return end
        local L = log[landed]
        check(math.abs(L.h - t.Blueprint.Air.TransportHoverHeight) < 1, 'set down at its hover height: ' .. L.h)
        check(hover and hover.tick == L.tick and hover.old == 'Down', 'Down -> Hover as it set down: ' .. tostring(hover and (hover.old .. ' at ' .. hover.tick)))
        for _, a in attaches do
            check(a.tick > L.tick, 'set down before the attach: ' .. L.tick .. ' / ' .. a.tick)
            check(a.layer == 'Land', 'cargo attaches in the Land layer: ' .. tostring(a.layer))
            check(a.tlayer == 'Land', 'the transport reads Land at the attach: ' .. tostring(a.tlayer))
        end
        check(lift ~= nil, 'it lifted off (Land -> Air)')
        if not lift then return end
        local T = log[lift].tick
        check(T == attaches[3].tick + 1, 'lift-off the tick after the attach: ' .. attaches[3].tick .. ' / ' .. T)
        check(up and up.tick == T and up.new == 'Up', 'Hover -> Up at lift-off: ' .. tostring(up and (up.new .. ' at ' .. up.tick)))
        for i = 1, 3 do
            local c = cargoAir['c' .. i]
            check(c ~= nil and log[c].tick == T, 'c' .. i .. ' to Air on the lift-off tick: ' .. tostring(c and log[c].tick))
            check(c ~= nil and c > lift, 'c' .. i .. ' after the transport')
        end
        note('set down ' .. L.tick .. ', attached ' .. attaches[3].tick .. ', lifted off ' .. T)
        -- Then it flies the cargo to the drop as before.
        for _ = 1, 200 do
            if table.getn(t:GetCargo()) == 0 then break end
            WaitTicks(1)
        end
        check(table.getn(t:GetCargo()) == 0, 'unloaded at the queued point')
        check(t:GetCurrentLayer() == 'Air', 'the transport stays in the air to unload: ' .. t:GetCurrentLayer())
    end)
    if not ok then check(false, tostring(err)) end
    ScenarioResult.done = true
end)
