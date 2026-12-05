-- Scenario test (tests/scenarios.rs): ARMY_1 / ARMY_2 have no AI; checks go
-- into ScenarioResult, which the test reads once `done` is set.
rawset(_G, "ScenarioResult", { done = false, failures = {}, notes = {} })
local function check(ok, msg) if not ok then table.insert(ScenarioResult.failures, msg) end end
local function note(msg) table.insert(ScenarioResult.notes, msg) end
local function done() ScenarioResult.done = true end
local function ground(x, z) return GetTerrainHeight(x, z) end
-- A collision beam that hits a unit ends as far along as the unit's centre
-- point (half its SizeY above its origin) is from the beam's start, inside
-- the hull, not where it enters the collision box (moho; real-game probe
-- probe_beamends). A Seraphim Lightning Tank's beam on a Fatboy (7.5 long,
-- 1.4 high): the end is level with the Fatboy's middle, 3.75 past its near
-- face.
ForkThread(function()
    WaitTicks(2)
    local laser = CreateUnitHPR('dslk004', 'ARMY_1', 400, ground(400, 600), 600, 0, 0, 0)
    local fatboy = CreateUnitHPR('uel0401', 'ARMY_2', 400, ground(400, 618), 618, 0, 0, 0)
    IssueStop({ laser, fatboy })
    fatboy:SetFireState(1)
    fatboy:SetMaxHealth(1000000)
    fatboy:SetHealth(fatboy, 1000000)
    local w = laser:GetWeaponByLabel('PhasonBeamGround')
    local beam = w.Beams[1].Beam
    local seen = false
    for _ = 1, 200 do
        WaitTicks(1)
        if beam:IsEnabled() then
            WaitTicks(2)
            if beam:IsEnabled() then
                local from, to, pos = beam:GetPosition(0), beam:GetPosition(1), fatboy:GetPosition()
                local length = VDist3(from, to)
                local centre = VDist3(from, { pos[1], pos[2] + 0.7, pos[3] })
                note(string.format('beam %.2f long, centre %.2f away, end z %.2f, fatboy z %.2f', length, centre, to[3], pos[3]))
                check(math.abs(length - centre) < 0.05, 'the beam is as long as the Fatboy\'s centre point is far')
                check(math.abs(to[3] - pos[3]) < 0.5, 'the beam ends level with the Fatboy\'s middle, not at its near face')
                seen = true
                break
            end
        end
    end
    check(seen, 'the beam fired')
    done()
end)
