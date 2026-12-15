//! The player bot (`--player-bot`): a stand-in player that runs in the
//! interface's Lua and plays the focus army through the interface's own
//! APIs, the ones a player's clicks and FAF's interface use. It reads only
//! what the interface sees (snapshots, fog of war) and acts only through
//! player commands, so its orders cross a networked game's lockstep as a
//! person's do. Its choices use its own random numbers (seeded by
//! `--player-bot-seed`), never the sim's: like a player, it decides on one
//! machine.
//!
//! Two scripts: the core (`player_bot/core.lua`: world model, actions,
//! scheduler, seed), then a mode run with the core as its `...`: the
//! built-in skirmish mode (`player_bot/skirmish.lua`), or a script given on
//! the command line. Both load as any interface script given to the engine
//! does ([`crate::ui::load_source`]: SupCom Lua, translated).
//!
//! Started once per game interface, by the window (`render::frame`) or the
//! headless driver (`render::headless_ui`), when `--ui-lua` would run.

use mlua::prelude::*;

/// The bot's core, shared by its modes.
pub const CORE: &str = include_str!("player_bot/core.lua");
/// The built-in mode: skirmish, playing to win.
pub const SKIRMISH: &str = include_str!("player_bot/skirmish.lua");

/// What `--player-bot` runs.
#[derive(Clone, Debug)]
pub struct PlayerBot {
    /// The mode's script (SupCom Lua, translated as any interface script
    /// is), run with the core as its `...`.
    pub mode: String,
    /// Its random numbers' seed.
    pub seed: u64,
    /// The mode's name in errors and the log.
    pub name: String,
}

impl PlayerBot {
    /// The bot of `--player-bot [FILE]`: the built-in skirmish mode without
    /// a file.
    pub fn load(file: Option<&std::path::Path>, seed: u64) -> std::io::Result<Self> {
        Ok(match file {
            Some(path) => PlayerBot { mode: std::fs::read_to_string(path)?, seed, name: format!("={}", path.display()) },
            None => PlayerBot { mode: SKIRMISH.to_owned(), seed, name: "=[engine player bot skirmish]".to_owned() },
        })
    }

    /// Starts it in a game's interface: `__player_bot_seed` set, the core
    /// run, then the mode given the core (it registers the core's beat
    /// function).
    pub fn start(&self, lua: &Lua) -> LuaResult<()> {
        // Lua numbers: keep the seed exact.
        lua.globals().raw_set("__player_bot_seed", (self.seed & ((1 << 52) - 1)) as f64)?;
        tracing::info!(seed = self.seed, "player bot starting");
        let core: LuaValue = crate::ui::load_source(lua, CORE, "=[engine player bot core]")?.call(())?;
        crate::ui::load_source(lua, &self.mode, &self.name)?.call(core)
    }
}
