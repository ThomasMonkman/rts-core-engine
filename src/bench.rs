//! `--bench <case>`: a stress test from `dev/scenes/stress` (a download's
//! `stress-tests/`) run headless as a benchmark. Each case is a fixed
//! map, script, seed and length, so runs on one machine compare; the engine
//! side (`engine::bench`) times the ticks and prints the summary.
//! `--bench all` runs each case in a process of its own, then prints a table.
//! `--bench-window` runs the case in a window instead, at `--speed max`
//! unless given one, with the case's scripted camera (keyed on the sim tick,
//! `render::camera_path`) unless `--camera` pins one, and records the
//! frames too (`engine::bench_frames`).
//! See docs/guides/benchmarks.md.

use std::path::{Path, PathBuf};

use clap::ValueEnum;

use crate::cli::Cli;
use crate::render::camera_path::{Key, key};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum BenchCase {
    /// 63 armies of 1000 fighters: one dogfight in the middle of stress_63.
    Air,
    /// 63 armies of 1000 tanks and 10 experimentals attacking the middle.
    Land,
    /// Two armies of 10,000 fighters on Seton's Clutch.
    AirDuel,
    /// Two armies of 25,000 land units spread over each half of Emerald
    /// Crater, attacking across the middle on a broad front.
    Front,
    /// A 60-minute 4v4 of the base AI on Seton's Clutch: a whole game's
    /// economy, building and fighting rather than one battle.
    Ai,
    /// Each of the above in turn, then a table.
    All,
}

/// One case's session. `warmup` covers the armies spawning (one a tick, 63
/// on stress_63); `ticks` is the measured part (unless `--ticks` says),
/// chosen to cover the battle's peak: on an M5 Pro, land and air peak at
/// ticks 100-250 and are winding down by 400, air-duel peaks at 250-350
/// and is over by 500, and front (its 50k units spawned by tick 24, the
/// lines meeting by ~300) holds its peak from 300 to 1000 and winds down
/// past 1200. The measured window spans several of the sim's full
/// Lua collections (`sim::gc::EVERY`), the usual worst ticks. The AI game
/// has no warmup: its whole hour is measured.
struct Preset {
    name: &'static str,
    map: &'static str,
    /// The stress script (`None`: an ordinary game, with the base AI in
    /// every slot).
    script: Option<&'static str>,
    armies: u32,
    warmup: u64,
    ticks: u64,
    /// `--bench-window`'s camera: keyframes by sim tick (from 0, the
    /// warmup's first), as a player watches the case: the wide shot, then in
    /// close to the units (where level of detail and draws cost most),
    /// across the battle, and out to the strategic zoom (icons). Each is a
    /// loop (it ends on the view it starts on) that plays over and over, and
    /// heads in from the start.
    camera: &'static [Key],
}

/// stress_63 (80 km): 63 armies spread up to 1200 from the middle (a few
/// within 100 of it), every one attack-moving on the middle. A 320-tick
/// loop: the whole battle for 12 s (the armies spawning, one a tick), in
/// close on the middle, along the brawl, out to a mid zoom and across to
/// the west, out to the whole battle's icons, and back. Air starts further
/// out (every army in view: 2600) for 6 s, then goes straight in on the
/// middle for the first contact, close enough (90) that the fighters draw
/// as models rather than strategic icons (at 150 they are still icons).
const STRESS_63_LAND: &[Key] = &[
    key(0, 2048.0, 2048.0, 1200.0),
    key(120, 2048.0, 2048.0, 1200.0),
    key(160, 2056.0, 2056.0, 90.0),
    key(210, 2160.0, 1960.0, 90.0),
    key(240, 2048.0, 2048.0, 500.0),
    key(270, 1720.0, 2048.0, 600.0),
    key(295, 2048.0, 2048.0, 2400.0),
    key(320, 2048.0, 2048.0, 1200.0),
];
const STRESS_63_AIR: &[Key] = &[
    key(0, 2048.0, 2048.0, 2600.0),
    key(60, 2048.0, 2048.0, 2600.0),
    key(110, 2052.0, 2052.0, 90.0),
    key(170, 2052.0, 2052.0, 90.0),
    key(210, 2160.0, 1960.0, 90.0),
    key(240, 2048.0, 2048.0, 600.0),
    key(270, 1720.0, 2048.0, 700.0),
    key(295, 2048.0, 2048.0, 2600.0),
    key(320, 2048.0, 2048.0, 2600.0),
];
/// Seton's Clutch (20 km): the two fleets (from 357, 673 and 672, 346)
/// fly at each other's start and meet in the middle from about tick 120.
/// A 370-tick loop: the whole map for 4 s, straight in on the middle for
/// the first contact, close enough (110) that the fighters draw as models,
/// across the brawl, out to a mid zoom, back in, and out.
const AIR_DUEL_PATH: &[Key] = &[
    key(0, 512.0, 512.0, 1400.0),
    key(40, 512.0, 512.0, 1400.0),
    key(100, 512.0, 512.0, 110.0),
    key(170, 540.0, 490.0, 110.0),
    key(230, 480.0, 540.0, 140.0),
    key(270, 512.0, 512.0, 450.0),
    key(310, 512.0, 512.0, 110.0),
    key(340, 512.0, 512.0, 110.0),
    key(370, 512.0, 512.0, 1400.0),
];
/// Emerald Crater (20 km): the two sides meet on a front across the middle
/// (z 512) by ~300. A 520-tick loop, about twice a run: the whole map while
/// the lines close, in close on the front's west end, along it to the east
/// end, out to a mid zoom, in on the south side's lines, and out.
const FRONT_PATH: &[Key] = &[
    key(0, 512.0, 512.0, 1400.0),
    key(120, 512.0, 512.0, 1400.0),
    key(180, 200.0, 512.0, 120.0),
    key(270, 512.0, 512.0, 60.0),
    key(360, 824.0, 512.0, 120.0),
    key(410, 512.0, 512.0, 700.0),
    key(460, 512.0, 620.0, 300.0),
    key(520, 512.0, 512.0, 1400.0),
];
/// Seton's Clutch's 4v4, a six-minute loop (played over and over all
/// hour): the whole map for 12 s, in on a north-east base, across to the
/// middle at a mid zoom, in on a south-west base, out to the whole map.
const AI_PATH: &[Key] = &[
    key(0, 512.0, 512.0, 1400.0),
    key(120, 512.0, 512.0, 1400.0),
    key(300, 672.0, 346.0, 150.0),
    key(900, 760.0, 300.0, 250.0),
    key(1500, 512.0, 512.0, 600.0),
    key(2100, 357.0, 673.0, 150.0),
    key(2700, 250.0, 750.0, 250.0),
    key(3600, 512.0, 512.0, 1400.0),
];

const AIR: Preset = Preset { name: "air", map: "/maps/stress_63/stress_63_scenario.lua", script: Some("air.lua"), armies: 0, warmup: 70, ticks: 330, camera: STRESS_63_AIR };
const LAND: Preset = Preset { name: "land", map: "/maps/stress_63/stress_63_scenario.lua", script: Some("land.lua"), armies: 0, warmup: 70, ticks: 330, camera: STRESS_63_LAND };
const AIR_DUEL: Preset = Preset { name: "air-duel", map: "/maps/SCMP_009/SCMP_009_scenario.lua", script: Some("air_duel.lua"), armies: 2, warmup: 70, ticks: 430, camera: AIR_DUEL_PATH };
const FRONT: Preset = Preset { name: "front", map: "/maps/SCMP_004/SCMP_004_scenario.lua", script: Some("front.lua"), armies: 2, warmup: 300, ticks: 700, camera: FRONT_PATH };
// Every start spot (8: a 4v4 with the default teams), 60 game minutes.
const AI: Preset = Preset { name: "ai", map: "/maps/SCMP_009/SCMP_009_scenario.lua", script: None, armies: 0, warmup: 0, ticks: 36_000, camera: AI_PATH };

/// The cases `all` runs, in order.
const ALL: [BenchCase; 5] = [BenchCase::Air, BenchCase::Land, BenchCase::AirDuel, BenchCase::Front, BenchCase::Ai];

/// The seed every bench plays with (any fixed one: the same battle each run).
const SEED: u64 = 1;

impl BenchCase {
    fn preset(self) -> &'static Preset {
        match self {
            BenchCase::Air => &AIR,
            BenchCase::Land => &LAND,
            BenchCase::AirDuel => &AIR_DUEL,
            BenchCase::Front => &FRONT,
            BenchCase::Ai => &AI,
            BenchCase::All => unreachable!("`all` runs the others"),
        }
    }
}

/// Where the stress scripts and their maps are: a download's
/// `stress-tests/` (its own vault) or the repo's `dev/scenes/stress` with
/// `dev/vault`, beside the working directory or the program.
struct Folders {
    scripts: PathBuf,
    vault: PathBuf,
}

fn locate() -> Result<Folders, String> {
    let mut bases: Vec<PathBuf> = std::env::current_dir().into_iter().collect();
    // The program's folder and up: a download's folder holds the program
    // (macOS: inside the .app, three folders down), the repo holds
    // target/<profile>/.
    if let Ok(exe) = std::env::current_exe() {
        bases.extend(exe.ancestors().skip(1).take(4).map(Path::to_path_buf));
    }
    for base in &bases {
        let download = base.join("stress-tests");
        if download.join("land.lua").is_file() {
            return Ok(Folders { scripts: download.clone(), vault: download });
        }
        let (scripts, vault) = (base.join("dev/scenes/stress"), base.join("dev/vault"));
        if scripts.join("land.lua").is_file() && vault.join("maps").is_dir() {
            return Ok(Folders { scripts, vault });
        }
    }
    Err("no stress tests found: looked for stress-tests/ (a download) or dev/scenes/stress (the repo) in the working folder and beside the program".into())
}

/// The map `--map` gives when it isn't passed.
const DEFAULT_MAP: &str = "/maps/scmp_009/scmp_009_scenario.lua";

/// Turns `cli` into `case`'s session: headless (`--bench-window`: in a
/// window, at max speed and the case's camera path unless given a speed or
/// a camera), no AI,
/// a fixed seed, the warmup plus the measured ticks. Returns the report's name (the case's,
/// plus the map and AI when the AI game was given its own) and the warmup
/// and measured ticks.
pub fn apply(cli: &mut Cli, case: BenchCase) -> Result<(String, u64, u64), String> {
    let preset = case.preset();
    // The stress scripts and their vault (the AI game needs neither).
    let stress = match preset.script {
        Some(name) => {
            let folders = locate()?;
            let script = folders.scripts.join(name);
            if !script.is_file() {
                return Err(format!("{} isn't there", script.display()));
            }
            Some((script, folders.vault))
        }
        None => None,
    };
    if stress.is_some() && (!cli.map.eq_ignore_ascii_case(DEFAULT_MAP) || !cli.ai.is_empty() || cli.ai_cheat.is_some() || cli.armies != 0) {
        return Err(format!("{} plays its own map and armies: --map, --ai, --ai-cheat and --armies are only for `--bench ai`", preset.name));
    }
    let measured = cli.ticks.unwrap_or(preset.ticks);
    if !cli.bench_window {
        cli.headless = true;
        // As a player's game: the interface on its own thread, fed a
        // snapshot every tick.
        cli.headless_with_ui = true;
    }
    // A session from the command line, not the front end (which, headless,
    // would wait for a lobby forever).
    cli.session = true;
    // The stress scripts move every army themselves. The AI game is the
    // base AI's (no `--ai`: FAF's default) in every slot on Seton's Clutch,
    // unless `--map`, `--ai`, `--ai-cheat` or `--armies` say otherwise (other maps and AIs
    // benchmarked the same way).
    let own_game = stress.is_none() && (!cli.map.eq_ignore_ascii_case(DEFAULT_MAP) || !cli.ai.is_empty() || cli.ai_cheat.is_some());
    cli.no_ai = stress.is_some();
    if stress.is_some() {
        cli.ai.clear();
        cli.ai_cheat = None;
        cli.armies = preset.armies;
    }
    if stress.is_some() || cli.map.eq_ignore_ascii_case(DEFAULT_MAP) {
        cli.map = preset.map.to_string();
    }
    cli.no_audio = true;
    cli.no_record = true;
    cli.player = stress.is_some().then_some(1);
    cli.seed = SEED;
    cli.script = stress.as_ref().map(|(s, _)| s.to_string_lossy().into_owned());
    // The stress cases mount their own vault (the maps they play on); the AI
    // game keeps `--vault` (game code that doesn't mount the base game's maps
    // itself, LOUD's, finds Seton's Clutch there).
    if let Some((_, vault)) = &stress {
        cli.vault = Some(vault.clone());
    }
    cli.ticks = Some(preset.warmup + measured);
    if cli.bench_window {
        // Flat out, so the frames are measured with the sim at full load.
        cli.speed.get_or_insert(rts_core_engine::engine::snapshot::SimControl::MAX);
        // The case's camera path (another map's is unknown: the
        // interface's own camera); `--camera` pins a view instead.
        if cli.camera.is_none() && !own_game {
            cli.camera_path = preset.camera.to_vec();
        }
    }
    let name = if own_game {
        let file = cli.map.rsplit('/').next().unwrap_or(&cli.map);
        let map = file.strip_suffix("_scenario.lua").unwrap_or(file);
        let ai = if cli.ai.is_empty() { "default AI".to_string() } else { cli.ai.join(" ") };
        let cheat = cli.ai_cheat.as_ref().map(|m| format!(" cheat {m}")).unwrap_or_default();
        format!("{} {map} {ai}{cheat}", preset.name)
    } else {
        preset.name.to_string()
    };
    Ok((name, preset.warmup, measured))
}

/// The name a case's report goes by.
pub fn name(case: BenchCase) -> &'static str {
    case.preset().name
}

/// `--bench all`: every case in a process of its own (a fresh engine and
/// heap each), with the rest of the command line; then one table, and
/// `--bench-out` gets every case's summary as one JSON array and
/// `--bench-graph` every case's graphs on one page.
pub fn run_all(out: Option<&Path>, graph: Option<&Path>) -> std::process::ExitCode {
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("--bench all: can't find this program to run the cases");
        return std::process::ExitCode::FAILURE;
    };
    let (rest, log) = passed_on(std::env::args_os().skip(1));
    // Each case's log beside the one asked for (or the default): game.air.log, ...
    let log = log.map(PathBuf::from).unwrap_or_else(rts_core_engine::install::default_log);
    let dir = std::env::temp_dir().join(format!("rts-bench-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("--bench all: {}: {e}", dir.display());
        return std::process::ExitCode::FAILURE;
    }
    let mut reports = Vec::new();
    let mut failed = false;
    for case in ALL {
        let name = name(case);
        let json = dir.join(format!("{name}.json"));
        let case_log = log.with_extension(format!("{name}.log"));
        let status = std::process::Command::new(&exe).args(&rest).arg("--bench").arg(name).arg("--bench-out").arg(&json).arg("--log").arg(&case_log).status();
        match (status, std::fs::read_to_string(&json)) {
            (Ok(s), Ok(text)) if s.success() => match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(v) => reports.push(v),
                Err(e) => {
                    eprintln!("--bench all: {name}'s summary: {e}");
                    failed = true;
                }
            },
            (Ok(s), _) => {
                eprintln!("--bench all: {name} failed ({s})");
                failed = true;
            }
            (Err(e), _) => {
                eprintln!("--bench all: {name} didn't start: {e}");
                failed = true;
            }
        }
        println!();
    }
    let _ = std::fs::remove_dir_all(&dir);
    // `--bench-window`: each head's mean FPS ("118/59").
    let fps = |r: &serde_json::Value| r["window"]["heads"].as_array().map(|h| h.iter().map(|h| format!("{:.0}", h["fps_mean"].as_f64().unwrap_or(0.0))).collect::<Vec<_>>().join("/"));
    let windowed = reports.iter().any(|r| fps(r).is_some());
    let fps_head = if windowed { format!(" {:>9}", "fps") } else { String::new() };
    println!("{:<10} {:>8} {:>8} {:>8} {:>8} {:>9} {:>6} {:>8}{fps_head}  checksum", "case", "mean", "p50", "p95", "p99", "worst", "cores", "MiB");
    for r in &reports {
        let f = |k: &str| r[k].as_f64().unwrap_or(0.0);
        let fps = if windowed { format!(" {:>9}", fps(r).unwrap_or_else(|| "-".into())) } else { String::new() };
        println!("{:<10} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>9.2} {:>6.2} {:>8.0}{fps}  {}", r["case"].as_str().unwrap_or("?"), f("mean_ms"), f("p50_ms"), f("p95_ms"), f("p99_ms"), f("worst_ms"), f("cpu_cores"), f("rss_peak_mb"), r["checksum"].as_str().unwrap_or("?"));
    }
    if let Some(path) = out {
        let json = serde_json::to_string_pretty(&reports).unwrap_or_default();
        if let Err(e) = std::fs::write(path, json + "\n") {
            eprintln!("--bench-out {}: {e}", path.display());
            failed = true;
        }
    }
    if let Some(path) = graph
        && let Err(e) = rts_core_engine::engine::bench::write_graph(path, &reports) {
        eprintln!("--bench-graph {}: {e}", path.display());
        failed = true;
    }
    if failed { std::process::ExitCode::FAILURE } else { std::process::ExitCode::SUCCESS }
}

/// The command line without `--bench`, `--bench-out`, `--bench-graph` and
/// `--log` and their values (each case is given its own), and the `--log` given.
fn passed_on(args: impl Iterator<Item = std::ffi::OsString>) -> (Vec<std::ffi::OsString>, Option<std::ffi::OsString>) {
    let mut out = Vec::new();
    let mut log = None;
    let mut it = args.peekable();
    while let Some(a) = it.next() {
        let s = a.to_string_lossy();
        if s == "--bench" || s == "--bench-out" || s == "--bench-graph" {
            it.next();
        } else if s == "--log" {
            log = it.next();
        } else if let Some(v) = s.strip_prefix("--log=") {
            log = Some(v.into());
        } else if !(s.starts_with("--bench=") || s.starts_with("--bench-out=") || s.starts_with("--bench-graph=")) {
            out.push(a);
        }
    }
    (out, log)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The AI game has no stress vault of its own: it keeps `--vault` (LOUD's
    /// init file mounts no base-game maps, so Seton's Clutch comes from there).
    #[test]
    fn the_ai_game_keeps_the_vault_given() {
        use clap::Parser;
        let mut cli = Cli::try_parse_from(["rts", "--vault", "/somewhere/vault"]).unwrap();
        apply(&mut cli, BenchCase::Ai).unwrap();
        assert_eq!(cli.vault.as_deref(), Some(Path::new("/somewhere/vault")));
        let mut cli = Cli::try_parse_from(["rts"]).unwrap();
        apply(&mut cli, BenchCase::Ai).unwrap();
        assert!(cli.vault.is_none());
    }

    /// The AI game takes another map, AI and army count; the stress cases
    /// keep their own.
    #[test]
    fn the_ai_game_takes_its_map_and_ai() {
        use clap::Parser;
        let mut cli = Cli::try_parse_from(["rts", "--bench", "ai"]).unwrap();
        let (name, _, _) = apply(&mut cli, BenchCase::Ai).unwrap();
        assert_eq!((name.as_str(), cli.map.as_str()), ("ai", AI.map));
        let mut cli = Cli::try_parse_from(["rts", "--bench", "ai", "--map", "/maps/SCMP_030/scmp_030_scenario.lua", "--ai", "loud", "--ai-cheat", "1.5", "--armies", "6"]).unwrap();
        let (name, _, _) = apply(&mut cli, BenchCase::Ai).unwrap();
        assert_eq!(name, "ai scmp_030 loud cheat 1.5");
        assert_eq!((cli.map.as_str(), cli.ai.as_slice(), cli.armies), ("/maps/SCMP_030/scmp_030_scenario.lua", &["loud".to_string()][..], 6));
        let mut cli = Cli::try_parse_from(["rts", "--bench", "land", "--map", "/maps/SCMP_030/scmp_030_scenario.lua"]).unwrap();
        assert!(apply(&mut cli, BenchCase::Land).is_err());
    }

    /// `--bench-window` keeps the window, and defaults the speed to max and
    /// the camera to the case's path; given ones are kept.
    #[test]
    fn a_windowed_bench_keeps_its_window() {
        use clap::Parser;
        use rts_core_engine::engine::snapshot::SimControl;
        let mut cli = Cli::try_parse_from(["rts", "--bench", "ai", "--bench-window"]).unwrap();
        apply(&mut cli, BenchCase::Ai).unwrap();
        assert!(!cli.headless);
        assert_eq!((cli.speed, cli.camera), (Some(SimControl::MAX), None));
        // The six-minute loop (played over and over, all hour).
        assert_eq!(cli.camera_path, AI.camera);
        let mut cli = Cli::try_parse_from(["rts", "--bench", "ai", "--bench-window", "--speed", "2", "--camera", "1,2,3"]).unwrap();
        apply(&mut cli, BenchCase::Ai).unwrap();
        assert_eq!((cli.speed, cli.camera), (Some(200), Some((1.0, 2.0, 3.0))));
        assert!(cli.camera_path.is_empty());
        let mut cli = Cli::try_parse_from(["rts", "--bench", "ai"]).unwrap();
        apply(&mut cli, BenchCase::Ai).unwrap();
        assert!(cli.headless && cli.speed.is_none() && cli.camera.is_none() && cli.camera_path.is_empty());
        assert!(Cli::try_parse_from(["rts", "--bench", "ai", "--bench-window", "--headless"]).is_err());
    }

    #[test]
    fn all_passes_on_everything_but_its_own_flags() {
        let args = ["--bench", "all", "--ticks", "50", "--bench-out=x.json", "--bench-graph", "g.html", "--log", "b.log", "--fa", "init.lua"].map(std::ffi::OsString::from);
        let (rest, log) = passed_on(args.into_iter());
        let rest: Vec<String> = rest.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(rest, ["--ticks", "50", "--fa", "init.lua"]);
        assert_eq!(log.as_deref(), Some(std::ffi::OsStr::new("b.log")));
    }
}
