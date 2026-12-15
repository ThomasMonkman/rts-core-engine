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
//!
//! All seats (`--player-bot-seats all`, a local headless game, dev only):
//! one interface plays every army, a bot per army, each with its own copy
//! of the core and the mode (so its own state and random numbers: the
//! seed plus the army). The driver runs a few seats each beat in turn,
//! acting as each seat's army around its step ([`crate::ui::UserVm::act_as`]):
//! the interface is otherwise an observer.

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
    /// Whom it plays.
    pub seats: Seats,
}

/// Whom the bot plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seats {
    /// The interface's own army (its focus army).
    #[default]
    Focus,
    /// Every army, a bot each (`--player-bot-seats all`).
    All,
}

/// Seats run each beat in `--player-bot-seats all` (each seat's step is
/// scaled up by how many beats it waits: [`step_scale`]).
pub const SEATS_PER_BEAT: usize = 16;

/// How much more a seat does in its step when `seats` share the beats
/// [`SEATS_PER_BEAT`] at a time: one beat in this many is its turn.
pub fn step_scale(seats: usize) -> usize {
    seats.div_ceil(SEATS_PER_BEAT).max(1)
}

impl PlayerBot {
    /// The bot of `--player-bot [FILE]`: the built-in skirmish mode without
    /// a file.
    pub fn load(file: Option<&std::path::Path>, seed: u64) -> std::io::Result<Self> {
        Ok(match file {
            Some(path) => PlayerBot { mode: std::fs::read_to_string(path)?, seed, name: format!("={}", path.display()), seats: Seats::Focus },
            None => PlayerBot { mode: SKIRMISH.to_owned(), seed, name: "=[engine player bot skirmish]".to_owned(), seats: Seats::Focus },
        })
    }

    /// Starts it in a game's interface: `__player_bot_seed` set, the core
    /// run, then the mode given the core (it registers the core's beat
    /// function).
    pub fn start(&self, lua: &Lua) -> LuaResult<()> {
        // Lua numbers: keep the seed exact.
        lua.globals().raw_set("__player_bot_seed", (self.seed & ((1 << 52) - 1)) as f64)?;
        lua.globals().raw_set("__player_bot_seat", false)?;
        tracing::info!(seed = self.seed, "player bot starting");
        let core: LuaValue = crate::ui::load_source(lua, CORE, "=[engine player bot core]")?.call(())?;
        crate::ui::load_source(lua, &self.mode, &self.name)?.call(core)
    }

    /// Starts army `army`'s seat (all seats): its own core and mode, seeded
    /// with the seed plus the army, its step `step_scale` times a beat's.
    /// The mode's beat function goes into `__player_bot_seats[army]`, for
    /// [`seat_beat`] (not FAF's beat functions: the driver runs it while
    /// acting as the army).
    pub fn start_seat(&self, lua: &Lua, army: u32, step_scale: usize) -> LuaResult<()> {
        let g = lua.globals();
        g.raw_set("__player_bot_seed", (self.seed.wrapping_add(u64::from(army)) & ((1 << 52) - 1)) as f64)?;
        g.raw_set("__player_bot_seat", army)?;
        g.raw_set("__player_bot_step_scale", step_scale)?;
        for table in ["__player_bot_seats", "__player_bot_states"] {
            if g.raw_get::<Option<LuaTable>>(table)?.is_none() {
                g.raw_set(table, lua.create_table()?)?;
            }
        }
        let started = (|| {
            let core: LuaValue = crate::ui::load_source(lua, CORE, "=[engine player bot core]")?.call(())?;
            crate::ui::load_source(lua, &self.mode, &self.name)?.call::<()>(core)
        })();
        g.raw_set("__player_bot_seat", false)?;
        started
    }
}

/// One beat of army `army`'s seat (all seats), the interface acting as it.
pub fn seat_beat(lua: &Lua, army: u32) -> LuaResult<()> {
    let seats: Option<LuaTable> = lua.globals().raw_get("__player_bot_seats")?;
    match seats.map(|s| s.raw_get::<Option<LuaFunction>>(army)).transpose()?.flatten() {
        Some(beat) => beat.call(()),
        None => Ok(()),
    }
}
