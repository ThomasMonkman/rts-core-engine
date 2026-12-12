# Benchmarks

## Criterion benches

`benches/engine.rs` holds the [criterion](https://github.com/bheisler/criterion.rs) benches for the hot paths: per-tick and per-unit sim code, and the startup pipeline.

```sh
cargo bench                          # every bench (release build; takes a while)
cargo bench -- scheduler             # only benches whose name contains "scheduler"
cargo bench -- 'sim/tick'            # a group, by its name prefix
FAF_REPO=/path/to/fa cargo bench     # FAF's Lua somewhere other than ../fa
```

The script and blueprint benches read FAF's Lua from `../fa` (or `FAF_REPO`), and a few read the game data beside the repo. Without them, those benches fail, naming the missing path.

Every bench function is listed in `criterion_group!` at the end of the file. Bench names start with their area (`scripts/compile Unit.lua`, `movement/...`, `sim/tick/1000 threads + sync`), and that name is what the filter matches.

### Comparing a change

Criterion compares each run with the previous one on the same machine (history in `target/criterion`). To compare a change properly, save a baseline from `develop` first:

```sh
git switch develop && cargo bench -- movement --save-baseline develop
git switch my-branch && cargo bench -- movement --baseline develop
```

Criterion then reports each bench's change and whether it's significant. Numbers only mean something against a baseline from the same machine. Keep the machine quiet while it runs (check `uptime`): a busy machine moves results by 10% or more, in both directions.

### Adding a bench

Add or extend a bench whenever you add or change per-tick, per-unit or startup code (see [CONTRIBUTING.md](../../CONTRIBUTING.md)), and add its function to `criterion_group!` at the end of `benches/engine.rs`. Don't bench one-off setters. `cargo check --benches` (part of the pre-merge checks) makes sure the benches still compile.

## Whole-game benchmark (`--bench`)

`--bench <case>` runs one of the stress tests headless as a benchmark, with FAF's interface running as in a player's game: a fixed map, script, seed and length, then a summary on stdout:

```sh
cargo run --release -- --bench land                 # one case
cargo run --release -- --bench all                  # air, land, air-duel, front, ai in turn, then a table
cargo run --release -- --bench air --ticks 200      # fewer measured ticks
cargo run --release -- --bench land --bench-out a.json   # the summary as JSON too
cargo run --release -- --bench all --bench-graph b.html  # graphs of every case on one page
```

| Case | What |
|---|---|
| `air` | `air.lua` on `stress_63`: 63 armies of 1000 fighters, one dogfight |
| `land` | `land.lua` on `stress_63`: 63 armies of 1000 tanks and 10 experimentals |
| `air-duel` | `air_duel.lua` on Seton's Clutch: two armies of 10,000 fighters flying at each other's start, meeting in the middle |
| `front` | `front.lua` on Emerald Crater: two armies of 25,000 land units (UEF vs Cybran) spread over each half of the map, attacking across the middle on a broad front: pathing, flow fields and avoidance over real terrain. Measures ticks 300-1000, the battle's peak (about 3 minutes) |
| `ai` | a 60-minute 4v4 of the base AI (FAF's default) on Seton's Clutch: a whole game's economy, building and fighting. With LOUD's init file it's LOUD's AI: `--init <LOUD init file> --vault <folder with maps/> --bench ai` (LOUD mounts no base-game maps itself, so the map comes from `--vault`, which this case keeps). `--map`, `--ai`, `--ai-cheat` and `--armies` run it on another map or with another AI (`--bench ai --map /maps/SCMP_030/scmp_030_scenario.lua --ai loud --ai-cheat 1.5`), still headless with the fixed seed and length; the report is then named after them (`ai scmp_030 loud cheat 1.5`) |

```
bench ai: 36000 ticks after 0 warmup, 17348 entities at most
  game      Seton's Clutch (/maps/SCMP_009/SCMP_009.scmap), 8 armies, 8 AIs (adaptive)
  ms/tick   mean 8.88  p50 9.09  p95 14.68  p99 20.22  worst 57.63 (tick 24199)
  stages    LuaThreads=4.15 Movement=2.31 Construction=0.91 Weapons=0.46 Intel=0.41 Projectiles=0.21 LuaGc=0.16 Threat=0.07
  process   2.44 cores busy (14% of 18 threads), memory at most 1082 MiB (Lua heap 325 MiB)
  time      startup 1.5 s, whole run 321.2 s
  checksum  5cd0ba4cf3c76ad5  (runs only compare when this matches)
  machine   Apple M5 Pro, 18 threads, 64 GB LPDDR5, GPU Apple M5 Pro, macOS 27.0.1 aarch64, build 0.3.1+311fb22b
```

- **Game**: the map's name and file, the players' armies (civilians left out) and how many are AIs, with their AI keys and LOUD's cheat multiplier (`--ai-cheat`). `--bench-out` has it as `game`, and the graph page shows it under the case's name.
- **Warmup** (the stress scripts): the first ticks (armies spawning, one a tick) are timed apart from the measured ones, so the two phases don't average into one number. `--ticks` sets only the measured ticks.
- **Checksum**: the sim state at the end. Two runs only compare when it matches: a different checksum means a different battle (a sim change, not just a speed change), and "faster" may only mean the units died sooner.
- **Worst ticks** are usually the sim's full Lua collection, every 100 ticks (`sim::gc::EVERY`).
- **Stages**: each tick stage's mean ms over the measured ticks (`watchdog::StageTimes`), slowest first.
- **Process**: the whole process's CPU time over the measured ticks' wall time, as cores busy (1.0 is one core flat out; the share is of the machine's threads), and the most resident memory and Lua heap seen after a tick. They're read through `sysinfo` after each tick, outside the timed part. CPU time is only to the millisecond, so it's only meaningful summed over many ticks. A low share with a slow tick means the time goes to serial work. The line is left out when the process can't be read. `--bench all`'s table has the cores and the most memory as columns.
- **Machine**: the CPU, its threads, the memory, the GPU, the OS and the build (`machine` in the JSON, with `ram_gb`, `ram_type`, `ram_mhz` and `gpu`). The memory's type and speed (`32 GB DDR4 3200 MHz`) come from the firmware on Windows and Linux, where Linux only lets root read them, and from `system_profiler` on macOS, where Apple silicon gives the type but no speed; what can't be read is left out. The GPU is the one the game would draw with (the bench draws nothing), left out on a machine without one. `src/hardware.rs`.
- The console shows only errors and a progress line; the log file (`--log`) has everything, including the usual `stage ms` lines.
- `--bench-out` adds every tick's ms (`tick_ms`), each stage's ms (`stage_ms`: `[stage, [ms...]]` for the stages that took any time) entity count (`entities`, and by kind in `entity_kinds`: live units, projectiles, props, other, and destroyed entities still in the array until compaction), the process's CPU ms and wall ms since the last tick's sample (`cpu_ms`, `wall_ms`: sum each over a stretch and divide for cores busy), and its resident memory and Lua heap in MiB (`rss_mb`, `lua_mb`), warmup first; `--bench all --bench-out` writes an array of every case's summary.
- `--bench-graph FILE.html` draws them: a self-contained page per run (`--bench all`: every case on one page) with the summary, ms per tick (warmup shaded, the p95 line), the same split by stage (stacked; the seven usually slowest stages each keep one colour, the rest are summed as Other) the entities stacked by kind (the grey sawtooth on top is destroyed entities awaiting compaction), cores busy (over at least 10 ticks a point; a dashed line at the machine's threads when the line gets that high) and memory (resident and Lua heap), all on one tick axis with one hover readout, and each stage's share. Long runs are drawn in buckets of whole GC periods (100 ticks for the AI game): each bucket's mean as the line, its fastest to slowest tick as the band. The page is `src/engine/bench_graph.html`.
- **In a window** (`--bench-window`): the case runs in the normal window rather than headless, and the summary adds the frames each head drew. The speed is `max` unless `--speed` says (the frames are measured with the sim at full load, and the run ends sooner); the camera follows the case's path, as a player watches it: the wide shot for 12 s, then in close to the units (where level of detail and draw calls cost most), across the battle, out to the strategic zoom, and back, a loop played over and over (32-52 s of game time for the stress cases, six minutes for `ai`). The path is keyframes by sim tick (`Preset::camera` in `src/bench.rs`; `src/render/camera_path.rs` runs a smooth curve through them, at the drawn tick between snapshots, so the camera glides rather than stepping each tick), so each tick is drawn from the same view on every run and machine whatever the FPS, and frames compare tick for tick. It's render-only: the checksum doesn't change. `--camera` pins one view instead; another map's `ai` game keeps the interface's own camera. The saved preferences are only read from `--prefs`, and without it vsync and the frame cap (FAF's Frametime option, 8 ms by default: 125 frames a second at most) are off, so the frames are the machine's (`--vsync on` keeps vsync on, the frame cap still off: the frames then leave the CPU and GPU to the sim); `--window-size`, `--second-head`, `--no-aa` and `--prefs` set the rest. The window is brought to the front: a hidden window (behind others, minimised, on another desktop, or no display) draws at 10 Hz, so its frames are left out of the summary, which counts them.

  ```
    window    speed max, Apple M5 Pro (Metal, IntegratedGpu)
    graphics  anti-aliasing off, fidelity medium, shadows low (1024 px, to LOD 260), textures medium, bloom off, sky on, look auto, frame cap none
    head 1    2048x1536 @2x windowed 120 Hz, Immediate (vsync off): 51.5 fps mean, p50 17.3 p95 27.1 p99 32.0 worst 123.2 ms (tick 235), made in p50 11.1 p95 14.7 ms (wait-bound 98%, cpu 2%)
  ```

  A frame is measured as the status bar measures it: the time since the head's last frame (what FPS and the percentiles count), and the main thread's, render thread's and GPU's time on it, the slowest of which is the time to make it (`made in`). What limited it is `cpu` or `gpu` when that work filled the frame, else `wait` (the bar's `vsync`: vsync, the Frametime cap, or waiting on something else). A frame the render thread held back for the GPU to finish an earlier one, for a quarter of the interval or more, is `gpu` too, whatever the GPU's timer says: on Apple GPUs the timer reads low (0.8 ms for frames the GPU finished one every 5), and frames that were waiting on the GPU used to read `wait`. On macOS with vsync off no frame waits for a drawable (`render/drawables.rs`: the frame is copied into one when one is free), so `wait` there is the frame cap or the main thread; before that, the wait for a drawable read as `wait` (it was mostly the GPU finishing the frame before), and now and then a whole run was held at the display's refresh rate. Only frames that drew a measured tick count. `graphics` is what's in effect at the end: FAF's Video options as the engine has them (anti-aliasing is SMAA or off: there's no MSAA), and the frame cap. Each head has its size in physical pixels, scale, mode (`windowed`, `borderless`, `fullscreen`, `offscreen`), refresh rate and present mode. In the JSON they're `window` (`speed`, `adapter`, `graphics`, `heads`); each head has the summary and every frame from tick 1 on as series (`frame_tick`, the tick it drew; `frame_at_ms`, since the first tick; `frame_ms`, `main_ms`, `render_ms`, `gpu_ms`; `bound`, a letter a frame: `c`, `g`, `w`, or `h` when the window was hidden). The graph puts each frame on the tick it drew: frames a second for every head, and each head's frame time. `--bench all --bench-window` runs each case in a window in turn, and its table gets an `fps` column. The sim's checksum is the same as headless. `src/engine/bench_frames.rs` and `src/render/bench.rs`.

  A window paces its interface by frames, not ticks, so in the `ai` game its `SimCallback`s (`SpawnSpecialPing` when a nuke launches, `ModeratorEvent`) can land on other ticks than a headless bench's, and from the first (about tick 28,000) the checksum can differ. The stress cases get no callbacks, so their checksums match headless. Compare a windowed `ai` run only with another windowed one, and use its frame and memory figures rather than its sim figures.
- **The interface** (headless, as `--headless-with-ui`): the case runs FAF's interface Lua on its own thread, a tick behind the sim (see [running.md](running.md#headless)), so the `ai` game gets the interface's `SimCallback`s as a player's game does, and its checksum still repeats. The tick's time includes any wait for the interface (the `Interface` stage: none unless the interface is the slower), and the summary adds a line with the interface's own time:

  ```
    interface mean 0.33  p95 0.35 ms/tick on its own thread, the sim waited 0.03 ms/tick for it
  ```

  `--bench-out` has it per tick as `interface_ms`, and the graph adds an Interface chart: its own time against the sim's wait. The tick also builds a snapshot for it (the `Snapshot` stage, about 9% of the tick in every case), and the other stages run a few percent slower beside the interface's thread. So results recorded before the interface was part of every run compare only with each other: the stress cases' checksums are the same either way, the `ai` game's aren't.
- The stress tests are found in a download's `stress-tests/` folder or the repo's `dev/scenes/stress` (with `dev/vault`), in the working folder or beside the program. The cases' lengths are in `src/bench.rs`; the engine side is `src/engine/bench.rs`.

Compare builds as with criterion: the same case on the same quiet machine, before and after, ideally alternating.

## Whole-game runs

Criterion times one function at a time. For the cost of a whole game, run a headless game in release. Its log has a `stage ms` line every 1000 ticks with each sim stage's ms/tick, the worst tick and its stages, and the path searches:

```sh
cargo run --release -- --headless --no-audio --ticks 3000
grep "stage ms" game.log
```

- **Stress maps** (`dev/scenes/stress/`: thousands of units per army, head-on battles, a city of structures): commands in [running.md](running.md#stress-maps-manual).
- **Long AI games**: [running.md](running.md#long-ai-games-manual).
- **Where the time goes inside a tick or a frame**: Tracy ([running.md](running.md#profiling-with-tracy)).

Compare runs the same way as the benches: the same command on the same machine, before and after, ideally alternating the two builds.

Results recorded during development are in [docs/archive/benchmark-results.md](../archive/benchmark-results.md).
