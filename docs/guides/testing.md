# Testing

Plain `cargo test` runs everything: the unit tests, every suite in `tests/` and the doctests, in
about a minute. Before merging into `develop`, run it and `cargo check --workspace --benches`, and
go by their exit codes, not a grep of the output.

```sh
cargo test                                    # everything
cargo test --lib                              # unit tests only
cargo test --test scenarios                   # one suite: tests/scenarios/*.lua + a 2000-tick AI game with no Lua errors
cargo test --test scenarios transport         # one test in it
cargo test --test player_orders               # player commands: stream, army check, queueing, replay == record
cargo test --bin rts-core-engine              # render-state tests and golden images (needs a GPU)
cargo test --bin rts-core-engine shader_lab   # the unit shaders on a made-up sphere (a GPU, no game data)
cargo check --workspace --benches             # the benches still compile
```

Benchmarks have their own guide: [benchmarks.md](benchmarks.md).

## How the suites run

Each suite process keeps session caches (the game-file index, translated and compiled scripts,
initialised blueprint state), so every test that boots a session after the first starts warm. A
process-per-test runner such as nextest loses those caches, so it isn't used.

Test binaries build under `[profile.test]`: `dev` with `opt-level = 3` and line-table debug info, so
the compute-heavy suites (the weapon audit census, scenario ticks) run optimised while `cargo run`
keeps its quick-to-build profile. The sim is fixed-point, so the optimisation level can't change its
results. A golden failure after a profile-only change is an engine bug, never a reason to re-record.

`dev/bench/test_suite_times.sh <outfile>` times each suite on its own, to compare a change against.

## Game data

Tests and benches resolve external data through `rts_core_engine::test_data`:

- **Forged Alliance install**: found where the engine itself looks ([packaging.md](packaging.md#finding-the-games-files-srcinstallrs)), or given with `RTS_GAME_DIR`. Base-game meshes, animations, and shaders are read directly from `gamedata/*.scd` (strictly read-only; no unpacked copy is needed).
- **FAF's Lua (pinned tag `3841`)**: uses `RTS_FA`, then sibling `../fa` (including beside a linked worktree's main checkout), then the engine's cache folder (`<cache_dir>/fa/3841-f643861f/`, auto-fetched once on demand from GitHub and shared across worktrees; `<cache_dir>` is `%LOCALAPPDATA%\rts-core-engine\cache` on Windows, `~/Library/Caches/rts-core-engine` on macOS, `~/.cache/rts-core-engine` on Linux). The first fetch downloads about 700 MB and takes about 1.9 GB on disk; the first test that needs it waits, with a message when it starts and when it's done. The tag and commit are `FAF_TAG` and `FAF_COMMIT` in `src/install.rs`; when they change, the old version's folder stays in the cache and can be deleted. Tests never look for a FAF client install (`%ProgramData%\FAForever` / `~/.faforever`), so goldens stay pinned; they use one only if `RTS_FA` names it. FAF's Lua at any other version or commit **fails** the tests, naming what was found; `RTS_ANY_FA_VERSION=1` runs on it anyway (to test local Lua edits you've committed, say).
- **Vault maps and mods** (`VAULT_ITEMS` in `src/test_data.rs`): use `RTS_VAULT`, then sibling `../faf-vault` (if it already has what the test needs), then `<cache_dir>/test-vault/`, filled on demand: two maps from FAF's content server, AI-Uveso v116 from its GitHub repository, and our own `monument_valley_63`, copied from `tests/vault/maps/`.

Every download is checked against a SHA-256 in `src/test_data.rs` before it's unpacked. When `FAF_TAG` changes, `FAF_COMMIT` and `FAF_ARCHIVE_SHA256` change with it.

Missing data **fails** loudly by default; tests don't pass silently. Set `RTS_SKIP_DATA_TESTS=1` to skip external-data tests without touching the network (CI does this), or `RTS_OFFLINE=1` to disallow on-demand downloads while still failing if data is absent locally. Linked git worktrees need no manual symlinks.

## Golden tests

A golden test compares a run with a file checked in under `tests/golden/`. Any change in behaviour
shows as a diff. After an intended change, re-record with `UPDATE_GOLDEN=1` and review the diff
before committing it.

| Golden | What it pins | Re-record |
|---|---|---|
| `fight.txt` | `dev/scenes/fight.lua`'s per-tick sim checksum | `UPDATE_GOLDEN=1 cargo test --test golden_fight` |
| `weapon_audit.txt` | every weapon's audit row ([audits.md](audits.md#weapon-audit)) | `UPDATE_GOLDEN=1 cargo test --test weapon_audit` |
| `images/*.png` | two rendered scenes: the UEF start area close up, the whole map zoomed out | `UPDATE_GOLDEN=1 cargo test --bin rts-core-engine golden_images`, then look at the new images |
| `images/look_<look>_<fidelity>.png` | every look (classic, FAF, LOUD) at every Fidelity (0 Low to 2 High): ships of the four factions off Seton's Clutch's beach, close and nearly level, with their reflections, the water and the sky. On FAF's data with the look forced, so the classic and LOUD images pin our ports of their shaders. Low is the same in every look and LOUD's Medium is the classic one | `UPDATE_GOLDEN=1 cargo test --bin rts-core-engine looks_and_fidelities`, then look at the new images |

The image comparison tolerates GPU rounding (mean channel difference under 2, under 1% of pixels off
by more than 32). The images were recorded on Apple silicon (Metal); another GPU may need its own.

Golden images are PNGs (`src/render/golden.rs`, 8-bit RGB): lossless, and GitHub, browsers and any
image viewer show them. A failing comparison writes two more beside the golden (both ignored by git):
`<name>.actual.png`, the frame, and `<name>.diff.png`, grey where the two agree and red where they
differ.

## Render-state tests

`src/render/render_tests.rs` drives a real engine into a real `Scene` on a windowless GPU device
(fixed interpolation, bones recorded for every model) and asserts on what the renderer worked out,
not on pixels, so results don't depend on the GPU. They check, for example:

- the Fatboy's drawn muzzles point at their targets (within 10 degrees)
- attached effects sit on their posed bones
- a 400-tick AI game leaves no entity drawn as a box and no asset failing to load (`Scene::asset_failures`)
- the vault maps' textures load, and decals cover their footprint

They skip without a GPU adapter and fail without the game data.

Each test loads the game's textures onto a device of its own, so with every core running one, a GPU
with little memory (4 GB) would run out; the cap below keeps them within the GPU's memory. If a test
still runs out, it fails naming wgpu's error. A test that can't get a device at all fails too once
another test in the run has had one; before that, it skips as without a GPU. A wgpu error on one of
the loaders' rayon workers fails the test whose device it was at its next frame, because a panic
there would abort the whole test binary.

### GPU memory cap

Each render test builds its own device and loads its own map, models and render targets, and libtest
runs one test per core, so a many-core machine with a small GPU would run out of GPU memory. Each
harness takes a share of a process-wide GPU memory budget before it creates its device, and holds it
until it's dropped (`src/render/gpu_budget.rs`); CPU tests don't queue. A harness costs 512 MB and
`stock_game_assets_all_load` 1300 MB; a share bigger than the whole budget waits and runs alone.

The budget is the adapter's memory: Metal's `recommendedMaxWorkingSetSize`, Vulkan's largest
device-local heap (half of it on a software adapter such as lavapipe, whose memory is system RAM),
else 2400 MB. The first harness prints the choice to stderr (`GPU test budget: ...`). Override it
with `RTS_TEST_GPU_BUDGET_MB=<MB>` or `RTS_TEST_GPU_SLOTS=<harnesses>`.

The harness runs at the lowest Texture Detail (`TEST_MIP_SKIP`, `ren_MipSkipLevels 4`: four mips left
out of every model and map texture); a test whose pixels or texture levels need whole textures (the
golden images, the texture-level tests) asks for them with `Harness::full_detail()`. Peak GPU memory,
measured on Metal with each test alone (a sampler reading `currentAllocatedSize` every 5 ms):

| Test | Full detail | Lowest |
|---|---|---|
| `stock_game_assets_all_load` | 2.11 GB | 1.08 GB |
| shield and build tests | 438-456 MB | 393-422 MB |
| tests kept at full detail (golden images, the looks, terrain mip levels) | 310-350 MB | 310-350 MB |
| median | 282 MB | 235 MB |
| `minimap_shows_each_sessions_map` | 84 MB | 84 MB |
| The biggest 4 / 8 / 16 at once (no cap) | 3.4 / 5.1 / 8.0 GB | 2.3 / 3.8 / 6.1 GB |

What's left of a harness is mostly the render targets, mesh buffers, the 48 MB of shadow maps and the
masks and water map (kept whole, as moho's are). On a Mac with
64 GB the cap doesn't bind; forced down to 2 slots, the render tests take about 30 s instead of 15.

## Shader validation

`src/render/shader_tests.rs` parses every WGSL module `build.rs` compiled and runs naga's validation
on it, the check wgpu makes when a pipeline is created. It needs no GPU and no game data, so it runs
in CI. `build.rs` alone doesn't catch these: the WESL compiler links modules without type-checking
them, and a type or binding error otherwise shows only when a machine with a device builds the
pipeline.

## Shader lab

`src/render/shader_lab.rs` runs the models' real pipelines and shader on a GPU device with no
engine and no game data, so it runs in CI, on Mesa's software GPU (lavapipe). Two tests:

- `unit_shaders_match_their_sheet` draws a sphere with made-up textures under a fixed sun through
  every pixel shader of the unit pass, each by a look, Fidelity and technique whose `mesh.fx` block
  names it, and compares the contact sheet with `tests/golden/shader_lab/unit_shaders.png`. A
  lighting change in any unit shader fails it, and the message names the shaders whose tiles
  differ. Tiles run in `techniques::Ps::ALL`'s order, eight shaders to a row; each shader has its
  colour on the left and its glow (what the bloom picks up) on the right. After an intended
  change: `UPDATE_GOLDEN=1 cargo test --bin rts-core-engine unit_shaders_match`, then look at the
  sheet. Each shader's pair of tiles is judged on its own, by two measures: its average colour
  may move by 0.35 of a level per channel (GPUs round both ways, so the Mac's and lavapipe differ
  by 0.12 at most; a changed constant moves a tile one way), and its mean channel difference
  stays under 1.5 (lavapipe: 0.58, on silhouettes and the wreckage shaders' noise). Judged over
  the whole sheet, one shader drawing 4% darker was lost in the rounding.
- `lighting_matches_hand_worked_numbers` runs `shaders/lab.wesl`, a fragment shader that calls
  lighting functions of `models.wesl` with known inputs, one case per pixel of a float target. The
  test compares what comes back with numbers worked by hand from FAF's `mesh.fx` (the HLSL, with
  the working in comments): the light helpers, the physically based set's terms, the four Medium
  unit shaders whole and the glow each shader writes. A port error is a wrong number, not a
  picture someone must judge. To cover another function, add a case to `lab.wesl` and its number
  to the test.

What the lab catches was checked by changing constants in `models.wesl` one at a time. The sheet
alone fails for a light or glow constant changed by 5 to 10% (the shadow fill, LOUD's light, a
shader's glow, the physically based ambient, the metal shader's reflection); the smallest changes
(one channel of one highlight coefficient, a 0.05 reflection made 0.06) move a tile by less than
GPUs differ and only the hand-worked numbers fail. A shader with no hand-worked case has the sheet
alone.

Both skip without a GPU adapter, unless `RTS_REQUIRE_GPU=1` (CI sets it, so a missing driver fails
there and doesn't pass by skipping). To run them as CI does on another machine, use a Linux
container with `mesa-vulkan-drivers` installed.

## Technique table

`render/techniques.rs` maps each mesh technique to a pixel shader per look and Fidelity.
`matches_the_mounted_mesh_fx` parses the technique blocks of FAF's and the base game's `mesh.fx`
and fails, naming the technique, when a block binds a different pixel shader than the table: a
port mistake, or FAF re-pointing a technique after we ported it. It needs the game data.
`shader_constants_match` keeps the shader's `PS_*` constants equal to the Rust enum.

## Scenario tests

Each `tests/scenarios/<name>.lua` sets up a situation with FAF's real unit scripts and records checks in
a global `ScenarioResult` (`check(ok, msg)`, `note(msg)`, `done()`). `tests/scenarios.rs` runs it in a
session whose two armies have no AI and no commanders, steps until `done`, and fails with the failed
checks. They cover what unit tests can't: the engine and FAF's Lua agreeing (upgrades, enhancements,
capture, reclaim, formations, bombing runs, flight, fuel, armor, transports).

Add one per new gameplay system: copy a file, keep the helper block at its top, and add a `#[test]`
naming it. Use the land around (380-430, 560-670) on the default map (east of x 440 is water from z 600 down, where land units drown); much of the rest is water.
Iterate with the binary first:

```sh
cargo run --release -- --headless --ticks 600 --script tests/scenarios/x.lua --log x.log
```

To watch them, `dev/show_scenarios.sh [names...]` plays each in a window in turn, with its name and
result on screen and the camera following its units. Options: `SPEED`, `ZOOM`, `HOLD` (ticks shown
after it's done) and `KEEP=1` (keep the logs). On Windows:
`powershell -ExecutionPolicy Bypass -File dev\show_scenarios.ps1 [names...]` with `-Speed`, `-Zoom`,
`-Hold` and `-Keep`.

## Determinism checks

Headless progress lines (every 1000 ticks) carry the sim `checksum`; two runs of the same setup must
print the same ones. They also carry `lua_bytes`, the sim VM's heap size, which differs between
platforms; that's why Lua collections run at fixed ticks ([determinism.md](../architecture/determinism.md)).

A soak test: two full-length 4v4s side by side, in release.

```sh
for r in 1 2; do ./target/release/rts-core-engine --headless --ticks 36000 --log soak_$r.log & done; wait
for r in 1 2; do grep progress soak_$r.log | grep -o 'checksum=[0-9a-f]*' | tr '\n' ' '; echo; done
```

A divergence can be rare, so run 6-8 at once. These switches narrow one down (`engine/mod.rs`
`run_ticks`, `api/command.rs`):

| Variable | Effect |
|---|---|
| `RTS_TRACE_TICKS=a-b` | log the checksum every tick in that range, to find the first tick that differs |
| `RTS_DUMP_TICK=t RTS_DUMP_FILE=path` | write every live entity's state (position, health, orders, motion) at tick t, to `diff` two runs. A range `a-b` writes `path.<tick>` for each tick |
| `RTS_REFERENCE=path` | `path` holds `tick checksum` lines from a trace; at the first tick that differs, dump to `RTS_DUMP_FILE` and stop |
| `RTS_GC_EVERY_TICK=1` | a full Lua collection after every tick (the sim must not change) |
| `RTS_GC_PARALLEL_MIN=bytes` | heap size from which a collection marks on rayon's pool (`sim/gc.rs`; default 32 MB). `0` puts every collection there, the tests' small heaps too; a huge value keeps all on one thread (the sim must not change either way) |
| `RTS_LOG_ISSUE_UNIT=id` | log every order given to that unit, with the Lua stack that gave it, and how each ends. Running the traceback changes the game; add `RTS_LOG_ISSUE_NOSTACK=1` to leave it unchanged |

Then instrument with a `--script` (wrap the FAF function that gave the order and log its inputs every
tick) and diff the two logs.

## Continuous integration

`.github/workflows/ci.yml` builds and tests on four platforms for every push to `main` / `develop`
and every pull request: Linux and Windows, each on x64 and arm64 (`ubuntu-24.04`,
`ubuntu-24.04-arm`, `windows-latest`, `windows-11-arm`). The sim must be bit-identical across
them, and the build and clippy differ per target: a lint that only fires on Windows once broke
`develop` with nothing to catch it. Each platform reports on its own (`fail-fast: false`), and a last
job, `test`, passes only when all four do: it's the check `develop`'s branch rule requires. Windows is
much slower, so its jobs get a longer timeout. macOS isn't run: it's the development machine.

CI has no game data, so it sets `RTS_SKIP_DATA_TESTS=1`: the data tests skip, and what's left is
the build, the unit tests, the data-free suites, the doctests, `cargo check --benches` and
[clippy](#clippy). On Linux the [shader lab](#shader-lab) runs too, on Mesa's software GPU (the
runner has no graphics card; the workflow installs `mesa-vulkan-drivers` and sets
`RTS_REQUIRE_GPU=1`, so a missing adapter fails rather than skips). On Windows it skips without an
adapter. `--no-fail-fast` reports every failing suite.

When a test program crashes on Windows (`STATUS_ACCESS_VIOLATION` and no failing test named), the
"Crash stacks (Windows)" step prints every thread's stack, and the run keeps a `crash-dumps-<platform>`
artifact for 30 days: the memory dump, the program and its symbols, to open in WinDbg or Visual Studio.

The player downloads are built by a separate workflow: [packaging.md](packaging.md#builds-in-ci-and-releases).

`.github/workflows/deny.yml` checks the dependencies with [cargo-deny](https://github.com/EmbarkStudios/cargo-deny),
configured by `deny.toml`. On every push and pull request: every crate we ship has a licence on the
allow list (the same list as `about.toml`, which writes the notices we ship), no wildcard version
requirements, and crates come from crates.io only. Weekly (Mondays) and on a manual run it also
checks the [RustSec](https://rustsec.org) advisories: vulnerable, unsound, unmaintained or yanked
crates. That runs on a schedule so that a newly published advisory doesn't fail unrelated pull requests.
Run it locally with `cargo deny check` (`cargo install --locked cargo-deny`). For an advisory that
`cargo update` can't fix (a dependency pins the affected version) and that doesn't reach us, add
its ID to `[advisories] ignore` in `deny.toml` with the reason. Duplicate crate versions are
listed as warnings only.

To keep CI quick:

- The compiled dependencies are cached by [rust-cache](https://github.com/Swatinem/rust-cache), keyed
  by `Cargo.lock`, the toolchain and the platform. Only `develop` saves the cache; a pull request restores
  `develop`'s.
- Our own crates always rebuild, at opt-level 0 and without debug info or incremental compilation
  (environment variables in the workflow). Without game data the tests run in seconds anyway, and
  debug info would fill the runner's disk.
- `build.rs` only watches git files that exist. Cargo treats a missing `rerun-if-changed` path as
  changed, and CI's shallow checkout has no `packed-refs`, so otherwise every cargo command rebuilt
  the engine crate.

## Clippy

`cargo clippy --workspace --all-targets -- -D warnings` must pass (CI runs it). The pinned toolchain
installs clippy. Two places configure it:

- `[workspace.lints.clippy]` in `Cargo.toml`: the default lints, minus a few allowed ones that fight
  the code's shape (long argument lists, nested generic types, indexed loops). Each workspace crate
  opts in with `[lints] workspace = true`.
- `clippy.toml`: the determinism bans (libm float functions, wall clock, `HashMap` / `HashSet`),
  turned on only in `src/engine/sim` and `src/engine/api` outside tests. See
  [determinism.md](../architecture/determinism.md#checked-by-clippy).

`cargo clippy --fix` applies most suggestions, with two catches. The repo isn't rustfmt-formatted,
so a collapsed `if` keeps its old body indentation, which you have to fix by hand. And check the
fixes: a guard or `inspect` rewrite can fail to compile, and `--fix` backs out the whole crate when
that happens.

## If the GPU tests crawl

On macOS, the first Metal call asks for the process's main bundle, and CoreFoundation lists the
directory the executable is in, `target/debug/deps`. Stale build output piles up there, and with
enough of it the listing takes many seconds per test process. `cargo clean` fixes it.
