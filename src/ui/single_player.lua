-- moho's LaunchSinglePlayerSession(sessionInfo) for the interface: a game
-- with no lobby (the retail campaign, the tutorial, FAF's command-line
-- skirmish), from the session info /lua/SinglePlayerLaunch.lua makes:
-- `scenarioInfo` (MapUtil.LoadScenario's: the scenario file's ScenarioInfo,
-- its `file`, the `Options`), `teamInfo` (the players' options, one per army
-- in the scenario's order) and `scenarioMods` (the mods to run). It becomes
-- the launch a lobby's `LaunchGame` leaves (`__engine_launch_request`, taken
-- by `UserVm::take_launch_request`): the options with the scenario's file,
-- each army's player (the human ones this machine's), the mods, and the
-- scenario's other fields (the campaign's `campaignInfo`, `tutorial`), which
-- the sim's ScenarioInfo takes over where the scenario file has none.
local sessionInfo = ...
local LOCAL_ID = '0'

local function copy(t)
    local out = {}
    for k, v in t do out[k] = v end
    return out
end

if type(sessionInfo) ~= 'table' then
    error('LaunchSinglePlayerSession: expected the session info table', 2)
end
local scenario = sessionInfo.scenarioInfo
if type(scenario) ~= 'table' or type(scenario.file) ~= 'string' then
    error('LaunchSinglePlayerSession: sessionInfo.scenarioInfo needs the scenario file (MapUtil.LoadScenario sets it)', 2)
end

local options = copy(scenario.Options or {})
options.ScenarioFile = scenario.file

local players = {}
for slot, player in sessionInfo.teamInfo or {} do
    local p = copy(player)
    if p.Human then p.OwnerID = LOCAL_ID end
    players[slot] = p
end

local extras = {}
for k, v in scenario do
    if k ~= 'Options' and k ~= 'file' then extras[k] = v end
end

rawset(_G, '__engine_launch_request', {
    Config = {
        GameOptions = options,
        PlayerOptions = players,
        GameMods = sessionInfo.scenarioMods or {},
        ScenarioInfo = extras,
    },
    LocalID = LOCAL_ID,
})
