-- The sim's side of dev/coop/run_missions.py, which puts `local KeepAlive =
-- true` or `false` above it. Logs each part of the mission as it opens (a new
-- playable area or mission number), how many units the armies it scripts have,
-- and when it is over, to tell a mission that plays from one that is stuck or
-- was lost; with KeepAlive the players' commanders
-- can't die: nobody plays these runs, and a dead commander ends the mission
-- before its timers ("Timed Expansion") open the later parts.
local function Part()
    local area = ScenarioInfo.PlayableArea or {}
    return table.concat({ area[1] or '', area[2] or '', area[3] or '', area[4] or '', tostring(ScenarioInfo.MissionNumber or '') }, ' ')
end

local function IsPlayer(brain)
    return string.find(brain.Name or '', '^Player') ~= nil
end

local function ScriptedUnits()
    local count = 0
    for _, brain in ArmyBrains do
        if not IsPlayer(brain) then
            count = count + table.getn(brain:GetListOfUnits(categories.ALLUNITS, false) or {})
        end
    end
    return count
end

local function ProtectCommanders()
    for _, brain in ArmyBrains do
        if IsPlayer(brain) then
            for _, unit in brain:GetListOfUnits(categories.COMMAND, false) or {} do
                if not unit.Dead then
                    unit:SetCanBeKilled(false)
                    unit:SetCanTakeDamage(false)
                end
            end
        end
    end
end

ForkThread(function()
    local last
    local most = -1
    local endedAt, over
    while true do
        local part = Part()
        if part ~= last then
            last = part
            LOG('coop mission: part at ' .. math.floor(GetGameTimeSeconds()) .. ' s: ' .. part)
        end
        local units = ScriptedUnits()
        if units > most then
            most = units
            LOG('coop mission: ' .. units .. ' scripted units')
        end
        -- FAF sets `OpEnded` during cutscenes too, and clears it after them.
        endedAt = ScenarioInfo.OpEnded and (endedAt or GetGameTimeSeconds()) or nil
        if endedAt and GetGameTimeSeconds() - endedAt > 120 and not over then
            over = true
            LOG('coop mission: over at ' .. math.floor(endedAt) .. ' s')
        end
        if KeepAlive then
            ProtectCommanders()
        end
        WaitSeconds(2)
    end
end)
