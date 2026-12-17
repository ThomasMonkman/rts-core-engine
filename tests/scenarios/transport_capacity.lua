-- Scenario test (tests/scenarios.rs): transports take what their attach
-- points hold, as the real game's do (dev/probes probe_transportslots). A
-- medium unit takes a medium point and blocks its Class2AttachSize nearest
-- small points, a large one Class3AttachSize; the largest board first; the
-- rest are left behind with their orders over and the brain told
-- OnTransportFull. Cargo hangs by its AttachPoint bone, facing as the
-- transport's bone does. (Ours used to fill every attach bone on its own:
-- a T1 transport took seven of eight mixed units.)
local function pos(e) local p = e:GetPosition() return Vector(p[1], p[2], p[3]) end
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local function ground(x, z) return GetTerrainHeight(x, z) end
ForkThread(function()
    local ok, err = pcall(function()
        WaitTicks(2)
        local brain = GetArmyBrain('ARMY_1')
        local full = 0
        local heard = brain.OnTransportFull
        brain.OnTransportFull = function(self) full = full + 1 if heard then return heard(self) end end
        local lanes = {
            -- The report: a T1 transport given eight mixed units takes the T3
            -- and two T1 (the real one: Attachpoint_Lrg_02 and the rear pair).
            { t = 'uea0107', z = 520, c = { 'uel0201', 'uel0201', 'uel0201', 'uel0103', 'uel0104', 'uel0106', 'uel0202', 'uel0303' },
              aboard = 3, bones = { [3] = { 'Attachpoint_Lrg_02' }, [1] = { 'Left_Attachpoint_sml_03', 'Right_Attachpoint_sml_03' } } },
            -- Three T2 and a T1: two T2 (one per side) and the T1.
            { t = 'uea0107', z = 560, c = { 'uel0202', 'uel0202', 'uel0202', 'uel0201' },
              aboard = 3, bones = { [2] = { 'Attachpoint_Med_01', 'Attachpoint_Med_03' }, [1] = { 'Left_Attachpoint_sml_03' } } },
            -- A T2 transport: three T3 fill all but its two rearmost small
            -- points; no T2 fits beside them.
            { t = 'uea0104', z = 600, c = { 'uel0303', 'uel0303', 'uel0303', 'uel0303', 'uel0202', 'uel0202', 'uel0201', 'uel0201', 'uel0201' },
              aboard = 5, bones = { [3] = { 'Attachpoint_Lrg_01', 'Attachpoint_Lrg_02', 'Attachpoint_Lrg_03' }, [1] = { 'Left_Attachpoint07', 'Right_Attachpoint07' } } },
            -- And a load it has room for, on the points the real one used.
            { t = 'uea0104', z = 640, c = { 'uel0201', 'uel0201', 'uel0201', 'uel0201', 'uel0202', 'uel0202', 'uel0303' },
              aboard = 7, bones = { [3] = { 'Attachpoint_Lrg_03' }, [2] = { 'Attachpoint_Med_02', 'Attachpoint_Med_05' },
                [1] = { 'Left_Attachpoint01', 'Left_Attachpoint02', 'Left_Attachpoint07', 'Right_Attachpoint07' } } },
        }
        for _, lane in lanes do
            lane.tr = CreateUnitHPR(lane.t, 'ARMY_1', 440, ground(440, lane.z) + 8, lane.z, 0, 0, 0)
            lane.units = {}
            for i, id in lane.c do
                local x, z = 400 + math.mod(i - 1, 4) * 4, lane.z - 4 + math.floor((i - 1) / 4) * 4
                lane.units[i] = CreateUnitHPR(id, 'ARMY_1', x, ground(x, z), z, 0, 0, 0)
            end
            lane.got = {}
            local got = lane.got
            local attached = lane.tr.OnTransportAttach
            lane.tr.OnTransportAttach = function(self, bone, unit)
                got[unit:GetEntityId()] = bone
                return attached(self, bone, unit)
            end
        end
        WaitTicks(5)
        for _, lane in lanes do IssueTransportLoad(lane.units, lane.tr) end
        for _ = 1, 200 do
            local busy = false
            for _, lane in lanes do
                for _, u in lane.units do
                    if table.getn(u:GetCommandQueue()) > 0 then busy = true end
                end
            end
            if not busy then break end
            WaitTicks(1)
        end
        WaitTicks(3)
        for li, lane in lanes do
            local cargo = table.getn(lane.tr:GetCargo())
            check(cargo == lane.aboard, 'lane ' .. li .. ' (' .. lane.t .. '): ' .. lane.aboard .. ' aboard, not ' .. cargo)
            local seen = {}
            for i, u in lane.units do
                local bone = lane.got[u:GetEntityId()]
                if u:IsUnitState('Attached') then
                    local want = lane.bones[u.Blueprint.Transport.TransportClass or 1] or {}
                    local fine = false
                    for _, b in want do if b == bone then fine = true end end
                    check(fine, 'lane ' .. li .. ' unit ' .. i .. ' (' .. lane.c[i] .. ') on ' .. tostring(bone) .. ', not one of ' .. table.concat(want, ' '))
                    check(not seen[bone], 'lane ' .. li .. ': two units on ' .. tostring(bone))
                    seen[bone] = true
                    -- Hung by its AttachPoint, at the transport's bone.
                    local a, b = u:GetPosition('AttachPoint'), lane.tr:GetPosition(bone)
                    check(VDist3(a, b) < 0.05, 'lane ' .. li .. ' unit ' .. i .. ': AttachPoint at ' .. bone .. ' (' .. VDist3(a, b) .. ' off)')
                else
                    check(table.getn(u:GetCommandQueue()) == 0, 'lane ' .. li .. ' unit ' .. i .. ' left behind, its order over')
                end
            end
        end
        check(full >= 3, 'the brain heard OnTransportFull for each transport left short: ' .. full)
        -- T1 cargo on a T1 transport's small points faces out to the side.
        local lane = lanes[1]
        for i, u in lane.units do
            if lane.c[i] == 'uel0201' and u:IsUnitState('Attached') then
                local h = math.abs(u:GetHeading() - lane.tr:GetHeading())
                if h > math.pi then h = 2 * math.pi - h end
                check(math.abs(h - math.pi / 2) < 0.2, 'a T1 tank on a small point faces sideways: ' .. h)
            end
        end
        -- A T3 bot's fold clip pitches its root (and AttachPoint) 12.6
        -- degrees; hung bone to bone, the bot tilts that much against the
        -- transport (the real one: about 12, from 2-decimal quaternions).
        -- T2s have no fold clip and hang level.
        WaitTicks(30)
        local function up(e)
            local q = e:GetOrientation()
            local x, y, z, w = q[1], q[2], q[3], q[4]
            return Vector(2 * (x * y - z * w), 1 - 2 * (x * x + z * z), 2 * (y * z + x * w))
        end
        local function tilt(u, t)
            local a, b = up(u), up(t)
            return math.deg(math.acos(math.min(1, a[1] * b[1] + a[2] * b[2] + a[3] * b[3])))
        end
        lane = lanes[4]
        for i, u in lane.units do
            if u:IsUnitState('Attached') and lane.c[i] ~= 'uel0201' then
                local want = lane.c[i] == 'uel0303' and 12.6 or 0
                local got = tilt(u, lane.tr)
                check(math.abs(got - want) < 1, 'lane 4 unit ' .. i .. ' (' .. lane.c[i] .. ') hangs tilted ' .. got .. ' degrees, not ' .. want)
                local a, b = u:GetPosition('AttachPoint'), lane.tr:GetPosition(lane.got[u:GetEntityId()])
                check(VDist3(a, b) < 0.05, 'lane 4 unit ' .. i .. ': still at its bone once folded (' .. VDist3(a, b) .. ' off)')
            end
        end
        note('aboard ' .. table.getn(lanes[1].tr:GetCargo()) .. ' ' .. table.getn(lanes[2].tr:GetCargo()) .. ' ' .. table.getn(lanes[3].tr:GetCargo()) .. ' ' .. table.getn(lanes[4].tr:GetCargo()))
    end)
    if not ok then check(false, tostring(err)) end
    ScenarioResult.done = true
end)
