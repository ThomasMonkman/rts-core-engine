# FAF's co-op campaigns: the engine's side

For whoever looks after the engine. FAF's co-op team has its own page: [coop-mission-list.md](coop-mission-list.md).

With `--game-type faf-coop-campaigns` ("Play FAF Co-op"), the main menu's Campaign button lists every
co-op campaign FAF has, downloads the missions that aren't on the computer, and opens FAF's own
lobby with one, alone or hosting. Without that game type nothing changes.

## Who owns what

| | Owner | Where |
|---|---|---|
| The missions: maps, scripts, voice-overs | FAF's co-op team | `FAForever/faf-coop-maps`, `FAForever/fa-coop` |
| The co-op lobby: options, slots, the launch | FAF's co-op team | the hooks in `fa-coop` (`mods/coop/hook/lua/ui`) |
| Which missions there are, their names, campaigns and order | the engine's list until `fa-coop` has its own, then FAF's co-op team | `src/lua_overrides/lua/ui/campaign/coopmissions.lua`, or `mods/coop/campaigns.lua` in `fa-coop` |
| The campaign screen, the downloads | the engine | below |

The aim is that a new or changed mission needs no engine release: a changed one is found by
downloading it, and a new one is a line in the co-op team's own list. No mission is special to the
engine, and no engine code names one.

## Where the code lives

| File | What it does |
|---|---|
| `src/lua_overrides/lua/ui/campaign/coopcampaigns.lua` | The screen, and `GetCampaigns()`: the list joined with what's installed. Uses FA's own campaign-select art and `selectcampaign.lua`'s `CreateBackground` and `Brackets` |
| `src/lua_overrides/lua/ui/campaign/coopmissions.lua` | The engine's list: only data |
| `src/lua_overrides/engine_hook/lua/ui/campaign/selectcampaign.lua` | Sends the Campaign button to the screen when the co-op mod is loaded |
| `src/lua_overrides/engine_hook/lua/ui/lobby/lobby.lua` (last hook) | The mission a co-op lobby opens on, when the one asked for isn't there |
| `src/net/coop_missions.rs` | Finds a mission's newest version in FAF's map vault and downloads it, on `net::map_download` and `net::vault` |
| `src/ui/net_lobby.rs` | The natives: `__coop_mission_download(mission, version)`, `__coop_mission_status(mission)` |
| `tests/coop_campaigns.rs` | The tests |
| `dev/coop/run_missions.py` | Runs every mission headless |

None of it reaches the sim. A mission is a map like any other from the lobby on.

## How it works

1. **The list.** `/mods/coop/campaigns.lua` (the co-op mod's own) if there is one, else
   `coopmissions.lua`. A list that can't be read or lacks a field is left out with a `co-op campaigns:`
   warning in the log that says what's wrong, and the next one is used.
2. **What's installed.** Every `/maps/*/*_scenario.lua`, by folder name without its `.vNNNN`. The highest
   version counts; a folder without a version (a mission maker's checkout) goes before any.
   Installed maps of `type = 'campaign_coop'` the list doesn't name are added to the campaign marked
   `others`, so a new mission is playable before any list has it.
3. **Downloading.** Only FAF's API knows a mission's current version, and it needs a FAF login. Its
   content server (`content.faforever.com/maps/`, where the lobby's map downloads come from) needs
   none. FAF's deployment gives a changed mission the next number and keeps the old zips, so
   the list names a version that is there, and the download asks (`HEAD`) for the ones after it until one
   is missing. The zip goes in the vault's `maps` folder, where the FAF client puts it, and is mounted at once.
4. **Playing.** Play opens FAF's skirmish lobby (`CreateLobby('None', ...)`, `HostGame`) on the mission;
   Host Game opens FAF's "Create LAN Game" screen with it. A player who joins without the mission
   downloads the host's exact version, as for every map: its folder is in the scenario path the host sends.
5. **Started by the FAF client** (`/gpgnet`): none of this runs. The client picks and downloads the mission.

## What it relies on

If one of these changes at FAF, this is what breaks:

| It relies on | If that changes |
|---|---|
| `fa-coop`'s hook of `uiutil.lua` sets `requiredType = 'campaign_coop'` (FAF's lobby reads it too) | `IsCoop()` is false: Campaign opens FAF's retail screen again |
| Missions are `type = 'campaign_coop'` | unlisted ones aren't picked up |
| Vault folders are `<mission>.vNNNN`, numbered in order, and old zips stay up | downloads say "it isn't in FAF's map vault" |
| `selectcampaign.lua` has global `CreateUI`, `CreateBackground`, `Brackets` | the screen fails to open, with a Lua error; `the_campaign_screen` fails |
| `lobby.lua` has global `CreateLobby`, `HostGame`, `ReturnToMenu` | the same |
| `init_coop.lua` beside the client's `init_faf.lua` ([packaging.md](packaging.md)) | the game type isn't found |

## Tests

- `cargo test --test coop_campaigns`: the list has no mistakes (this one runs without game data, so in
  CI); installed and listed missions come together; the co-op mod's list wins and a broken one doesn't; the
  whole screen, with the downloads played by the test; Skirmish without a mission.
- `cargo test --test coop_campaigns -- --ignored --nocapture` (network): FAF's vault has every
  listed mission, and which have a newer version than the list says.
- `python3 dev/coop/run_missions.py` runs every mission headless and prints which had Lua errors. It needs
  checkouts of `fa`, `fa-coop` and `faf-coop-maps` beside this repository, and no FAF client. Worth
  running when `FAF_TAG` moves, when `fa-coop` or `faf-coop-maps` releases, and after changes to
  platoons, objectives or the AI brain. `--minutes 30 --keep-alive` reaches the later parts. Don't
  test missions with a plain `--headless`: their openings wait for the interface's camera moves, so
  nothing ever happens, and nothing goes wrong (the script uses `--headless-with-ui`).

## Bringing the engine's list up to date

Only needed for a new mission, and only while `fa-coop` has no list of its own:

1. Add the line to `coopmissions.lua`, in the campaign and place FAF's client shows it.
2. Run the ignored test above: it says if the version is wrong. Raising the other versions to the ones it
   prints saves a request per download, and offers the update to players who have an older copy.
3. `python3 dev/coop/run_missions.py <mission>`.

## What it doesn't do

- FAF's co-op leaderboard and replays: results go to FAF only from games its client started.
- Remember which missions you've finished.
- Voice-overs and movies of the 2007 campaigns: the FAF client fetches them (`*_VO.nx2`, `SCCA_FMV.nx2`)
  when it starts a co-op game. Without them the missions play with text.
- Start without a FAF client: `init_coop.lua` and the co-op mod still come from it.
- Offer an update the list doesn't know of: an installed mission is updated when the list's version
  is higher.
