//! The player bot (`--player-bot`): a stand-in player that runs in the
//! interface's Lua (`player_bot.lua`, or a script given on the command
//! line) and plays the focus army through the interface's own APIs, the
//! ones a player's clicks and FAF's interface use. It reads only what the
//! interface sees (snapshots, fog of war) and acts only through player
//! commands, so its orders cross a networked game's lockstep as a person's
//! do. Its choices use its own random numbers (seeded by `--player-bot-seed`),
//! never the sim's: like a player, it decides on one machine.
//!
//! Started once per game interface, by the window (`render::frame`) or the
//! headless driver (`render::headless_ui`), when `--ui-lua` would run.

use mlua::prelude::*;

/// The built-in bot.
pub const BUILT_IN: &str = include_str!("player_bot.lua");

/// What `--player-bot` runs.
#[derive(Clone, Debug)]
pub struct PlayerBot {
    /// The script (SupCom Lua, translated as any interface script is).
    pub code: String,
    /// Its random numbers' seed.
    pub seed: u64,
    /// The script's name in errors and the log.
    pub name: String,
}

impl PlayerBot {
    /// The bot of `--player-bot [FILE]`: the built-in one without a file.
    pub fn load(file: Option<&std::path::Path>, seed: u64) -> std::io::Result<Self> {
        Ok(match file {
            Some(path) => PlayerBot { code: std::fs::read_to_string(path)?, seed, name: format!("={}", path.display()) },
            None => PlayerBot { code: BUILT_IN.to_owned(), seed, name: "=[engine player bot]".to_owned() },
        })
    }

    /// Starts it in a game's interface: `__player_bot_seed` set, then the
    /// script run (it registers its own beat function).
    pub fn start(&self, lua: &Lua) -> LuaResult<()> {
        // Lua numbers: keep the seed exact.
        lua.globals().raw_set("__player_bot_seed", (self.seed & ((1 << 52) - 1)) as f64)?;
        tracing::info!(seed = self.seed, "player bot starting");
        crate::ui::run_source(lua, &self.code, &self.name)
    }
}
