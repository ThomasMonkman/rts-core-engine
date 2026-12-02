-- The player's answer to a campaign operation's faction dialog (Forged
-- Alliance's first operation asks after its opening): UEF, a second after
-- the operation asks. Headless runs have nobody to click it.
local ScenarioFramework = import('/lua/ScenarioFramework.lua')
local request = ScenarioFramework.RequestPlayerFaction
ScenarioFramework.RequestPlayerFaction = function(callback)
    request(callback)
    ForkThread(function()
        WaitSeconds(1)
        ScenarioFramework.OnFactionSelect({ Faction = 'uef' })
    end)
end
