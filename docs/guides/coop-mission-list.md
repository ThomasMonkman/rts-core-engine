# FAF's co-op campaigns: for the co-op team

For FAF's co-op team and mission makers. No Rust needed. How the engine does it is in
[coop-campaigns.md](coop-campaigns.md).

This engine runs your missions as they are: `init_coop.lua`, the co-op mod's hooks, the maps and their
scripts, unchanged. Its main menu has one thing the original game hasn't: a Campaign screen that lists all
your campaigns, downloads missions and opens the co-op lobby with them.

## What you need to do

| You | The engine |
|---|---|
| **change a mission** and deploy it as always | Nothing to do. A download finds the new version by itself |
| **add a mission** | It needs a line in the list (below). Until then it still shows, under "Standalone missions", for anyone who has the map |
| **rename a mission's folder** | Change `folder` in the list, and set `version` to one the new folder has in the vault |
| **remove a mission** | Take its line out. Players who have it still see it, under "Standalone missions" |

## The list

It is a Lua file with only data in it. The engine comes with one (`src/lua_overrides/lua/ui/campaign/coopmissions.lua`),
but **you can own it**: put yours in `fa-coop` as `mods/coop/campaigns.lua`. The engine then uses that and
ignores its own. The FAF client already delivers everything in `mods/`, so it reaches players with your next
`fa-coop` release, with no engine release and nobody else's approval. The original game never reads it.

Start from a copy of the engine's file. It looks like this:

```lua
Campaigns = {
    {
        name = 'Coalition Campaign',
        tag = 'CUSTOM',
        numbered = true,
        missions = {
            { folder = 'FAF_Coop_Operation_Blockade', name = 'Blockade', version = 5 },
            { folder = 'FAF_Coop_Operation_Holy_Raid', name = 'Holy Raid', version = 4 },
        },
    },
    {
        name = 'Standalone missions',
        tag = 'CUSTOM',
        others = true,
        missions = {
            { folder = 'FAF_Coop_Prothyon_16', name = 'Prothyon - 16', version = 21 },
        },
    },
}
```

Campaigns and missions show in the order they're written.

| A campaign's | |
|---|---|
| `name` | What the screen shows. Can be a `<LOC key>text` string |
| `tag` | `UEF`, `CYBRAN`, `AEON` or `SERAPHIM` (with the faction's icon and colour), `OFFICIAL` or `CUSTOM` |
| `numbered` | `true` when the missions are meant to be played in order: they get their number |
| `others` | `true` on one campaign: installed co-op missions the list doesn't name are added to it |
| `missions` | The missions |

| A mission's | |
|---|---|
| `folder` | Its folder in `faf-coop-maps`, without a version |
| `name` | What the list shows. Can be a `<LOC key>text` string |
| `version` | A version that is in FAF's map vault: the number after `.v` in the deployed folder. Not `map_version` in your repository. It needn't be the newest, but it must exist: the engine asks for this one, then for the next ones. A player with an older copy than this is offered the update |

The mission's description, players and preview picture come from the map itself: `description` and the `Player` armies in
`_scenario.lua`, and the picture inside the `.scmap` that `map` names.

**A mistake in your list** (a missing comma, a mission without a `version`) doesn't leave players without
campaigns: the engine writes a warning that starts with `co-op campaigns:` and says what's wrong to
`game.log`, and uses its own list.

## Adding a mission, start to finish

1. Merge it into `faf-coop-maps`, with `type = 'campaign_coop'` in its `_scenario.lua`.
2. Add it to FAF's database and to the list in `CoopMapDeployer.kt` (`FAForever/gitops-stack`), and deploy it, as always.
3. Add its line to the list. For a mission just deployed for the first time, `version` is 1.
4. Try it in this engine (below).

## Trying your missions in this engine

**While working on one:** put the mission's folder, without a version in its name, in your vault's `maps` folder (the
one the FAF client downloads maps to) and start "Play FAF Co-op". It shows as "your copy" and is used before any
downloaded version.

**All of them at once, without playing:** with this repository, `fa`, `fa-coop` and `faf-coop-maps` cloned
side by side:

```sh
cargo build --release
python3 dev/coop/run_missions.py                               # every mission, 10 game minutes on hard
python3 dev/coop/run_missions.py holy_raid --minutes 30 --keep-alive
```

It says which missions had a Lua error and shows the first ones. `parts` is how many times the map or the
mission's stage changed, and `enemies` the most units its scripted armies had: 1 part and next to no enemies
means it is stuck in its opening. `over at` is when it ended: nobody plays, so a mission with something to
defend is lost. With `--keep-alive` the player's commander can't die, so Timed
Expansion opens the later parts.
Nobody plays, so it can't tell you that a mission can be won.

## When something is wrong

| What you see | Look at |
|---|---|
| A mission says "failed" and "it isn't in FAF's map vault" | `folder` or `version` in the list: is `https://content.faforever.com/maps/<folder in lower case>.v<4 digits>.zip` there? |
| Players still get the old mission | They play the copy they have until the list's `version` is higher than it. Raise it |
| Your list isn't used | `game.log`, the line starting `co-op campaigns:` |
| A mission is listed twice | Its `folder` in the list isn't spelled like the map's folder |
| It works in the original game and not here | An engine bug: open an issue on [rts-core-engine](https://github.com/ThomasMonkman/rts-core-engine/issues) with `game.log` and the mission's name. Please don't change the mission for it |

## An idea for later

The list repeats what FAF's database knows (the campaigns, their order, each mission's version), because the API
that has it needs a login. If FAF ever publishes that openly, for example as a file the map deployment writes beside the maps, the
engine could read it and this list could go.
