-- moho's LaunchSinglePlayerSession(sessionInfo) for the interface: a game
-- with no lobby (the retail campaign, the tutorial, FAF's command-line
-- skirmish), from the session info /lua/SinglePlayerLaunch.lua makes:
-- `scenarioInfo` (MapUtil.LoadScenario's: the scenario file's ScenarioInfo,
-- its `file`, the `Options`), `teamInfo` (the players' options, one per army
-- in the scenario's order) and `scenarioMods` (the mods to run). It becomes
-- the launch a lobby's `LaunchGame` leaves (`__engine_launch_request`, taken
-- by `UserVm::take_launch_request`), marked `SinglePlayer`: the options,
-- each army's player (the armies made are exactly these: a map's extra
-- armies only if listed, and the human ones are this machine's), the mods,
-- and the scenario info's other fields (its `file`, the campaign's
-- `campaignInfo`, `tutorial`), which the sim's ScenarioInfo takes over where
-- the scenario file has none (the real game's, `probe_sp_launch`).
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

local players = {}
for slot, player in sessionInfo.teamInfo or {} do
    players[slot] = copy(player)
end

local extras = {}
for k, v in scenario do
    if k ~= 'Options' then extras[k] = v end
end

rawset(_G, '__engine_launch_request', {
    Config = {
        GameOptions = copy(scenario.Options or {}),
        PlayerOptions = players,
        GameMods = sessionInfo.scenarioMods or {},
        ScenarioInfo = extras,
    },
    LocalID = LOCAL_ID,
    SinglePlayer = true,
})
