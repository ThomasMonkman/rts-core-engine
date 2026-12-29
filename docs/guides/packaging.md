# Packaging: giving the engine to other people

The download is the engine alone. Players bring the two things it runs on, which aren't ours to ship:

- **Supreme Commander: Forged Alliance** (Steam app 9420, or GOG): the game's data (`gamedata/*.scd`,
  `sounds/`, `movies/`, `maps/`, `fonts/`).
- **FAF's Lua**: the FAF client's data folder (`C:\ProgramData\FAForever`: `bin/init_faf.lua` mounting
  its `gamedata/*.nx2`), or a checkout of github.com/FAForever/fa (its `init_local_development.lua`: at
  the root before FAF 3839, in `setup/bin/` since).

Everything else is built into the binary: shaders, Lua shims, the engine's `lua_overrides`
(`LUA_OVERRIDES` in `src/engine/mod.rs`, mounted ahead of everything) and the licence (`--license`).

## Finding the game's files (`src/install.rs`)

First match wins:

| # | Where | Notes |
|---|---|---|
| 1 | `--fa <DIR>` / `--game-dir <DIR>`, then `RTS_FA` / `RTS_GAME_DIR` | a path given here that's wrong is an error, not skipped: nothing else is tried, and a saved pick isn't used in its place (the message names the folder, what gave it and what was expected in it) |
| 1½ | the folder above the executable's (game folder only) | when it stands in for the game's `bin/SupremeCommander.exe` (below); an absolute path, so it wins over the dev layout's `../`, which a launcher's working directory can point anywhere |
| 2 | `../fa`, `../Supreme Commander Forged Alliance` (and beside a linked git worktree's main checkout) | the development layout, ahead of the settings, so a saved pick never redirects `cargo run` |
| 3 | `settings.ini` in the settings folder | written when the player picks folders in the "not found" dialog; a saved folder that's gone is skipped; the test cache's FAF archive (5) is never saved |
| 4 | beside the executable (beside the `.app` on macOS): `fa/`, `FAForever/`, `Supreme Commander Forged Alliance/` | a portable folder |
| 5 | in a source checkout only, the test cache's pinned FAF archive if present; then `%ProgramData%\FAForever` (Windows), `~/.faforever` (Linux, macOS) | the FAF client: `bin/init_faf.lua`, and the game folder from its `fa_path.lua` |
| 6 | Steam libraries (`config/libraryfolders.vdf` & `steamapps/libraryfolders.vdf`), then GOG / Heroic folders | Windows: Steam & GOG Registry entries plus `%ProgramFiles(x86)%\Steam`, `%ProgramFiles%\Steam`, `%SystemDrive%\GOG Games`, `%ProgramFiles(x86)%\GOG Galaxy\Games`, `%ProgramFiles%\GOG Galaxy\Games`; macOS: `~/Library/Application Support/Steam`; Linux: `$XDG_DATA_HOME/Steam`, `~/.local/share/Steam`, `~/.steam/steam`, `~/.steam/debian-installation`, Flatpak's `~/.var/app/com.valvesoftware.Steam/.local/share/Steam`, Snap's `~/snap/steam/common/.local/share/Steam`; macOS & Linux GOG/Heroic: `~/GOG Games`, `~/Games/Heroic`, `~/Games` |

A game folder must hold `gamedata/units.scd`. If something is still missing, a windowed run asks with a
native folder picker (`rfd`) and saves the answer; a headless run logs what's missing and how to give
it, and exits with code 2.

`--fa` is FAF's Lua, never a folder of maps and mods: that's `--vault <DIR>` (a folder with `maps/`
and / or `mods/` in it, [running.md](running.md)). A vault given as `--fa` has no init file, so it's
"not found" on every start, even after a folder was picked and saved; the message says it looks like
a vault. A player's usual command is `rts-core-engine --vault "<folder with maps and mods>"`, with
`--fa "<FAF folder>"` only when FAF isn't found by itself.

Two adjustments make any FAF install work from anywhere:

- FAF's development init file hard-codes `local locationOfRepository = '<path>'` (a placeholder in a
  fresh clone). The engine replaces that line with the checkout's root (the nearest folder above the
  init file holding `lua/version.lua`) before running it.
- FAF's init files `dofile` the FAF client's `fa_path.lua`, which names the game folder the client
  uses. After that `dofile` the engine restores `fa_path` to the folder it found, so a FAF data folder
  copied from Windows to a Mac still works.

`--fa` also takes any init file (`--init <FILE>` is the same option under the name that fits one): LOUD's (`<FA>/LOUD/bin/LoudDataPath.lua`, or a Git-LOUD
checkout's `bin/SupComDataPath.lua`) runs LOUD instead of FAF ([running.md](running.md#loud)). Init files
are read as moho reads them: Windows paths and wildcards in `mount_dir` work on every platform.
`--game-type base|loud` finds the init file in the game folder instead (`base`:
`bin/SupComDataPath.lua`, the base game's own Lua with the campaign; `loud`: `LOUD/bin/LoudDataPath.lua`,
else `Git-LOUD/bin/SupComDataPath.lua`, with the game folder as the vault unless `--vault` is given).
`--game-type faf-coop-campaigns` searches for FAF as usual, then runs the FAF client's `bin/init_coop.lua` beside the
`init_faf.lua` it found (the FAF client writes it when it first starts a Co-op game): FAF's co-op mod,
whose campaign missions are picked in the skirmish lobby. `--game-type faf` is the usual search. It can't be given with `--fa` / `--init`, and an init file it
finds isn't saved to `settings.ini`. If it isn't there, a dialog (windowed) or the log (headless)
names the files it looked for, and the program stops. Under FAF, the campaign briefing's Launch
button (which FAF turns off) says to use `--game-type base` or `faf-coop-campaigns` (an engine hook,
`src/lua_overrides/engine_hook/lua/ui/campaign/operationbriefing.lua`).

Every package holds four launch files from `dev/package/launchers/` (`.bat` on Windows, `.command`
on macOS, `.sh` on Linux): `Play FAF`, `Play FAF Co-op`, `Play Base Game` and `Play LOUD`, each starting the program
with its `--game-type` (extra options pass through). The macOS ones open the app beside them, else
the installed one.

### Standing in for `bin/SupremeCommander.exe` (LOUD's launcher)

The engine takes the real game's command line, so it can replace the game's exe and be started
by whatever starts that. LOUD's `LOVE-LOUD.exe` runs, from the Forged Alliance folder,
`bin\SupremeCommander.exe /log "LOUD\bin\LOUD.log" /init "..\LOUD\bin\LoudDataPath.lua"`
(older versions: `/log "..\LOUD\bin\LOUD.log"`).

- `/init <file>` is `--init <file>` (`--fa`), `/log <file>` is `--log <file>` (`cli::moho_args`). Relative
  paths are read as the real game reads them: `/init` from the program's folder, `/log`
  from the working directory, each from the other folder when only that one has the file (or
  the log's folder). A log that still can't be created falls back to the default log. Other switches (`/nobugreport`, `/gpgnet ...`) are dropped with their
  values and logged.
- The game folder is the one above the program's (`<FA>/bin/..`), ahead of a saved pick (row 1½
  of the table above).
- `dev/package/install-as-supcom.ps1 -GameDir <FA>` copies a static-CRT build over
  `bin\SupremeCommander.exe`, keeping the original as `SupremeCommander.original.exe`;
  `-Restore` puts it back (so does Steam's "Verify integrity of game files").

The settings folder is `%APPDATA%\rts-core-engine`, `~/Library/Application Support/rts-core-engine` or
`~/.config/rts-core-engine`. Outside a source checkout (no `Cargo.toml` + `src/main.rs` in the working
directory) the log defaults to `game.log` beside the executable (beside the `.app` on macOS, since
writing inside a signed bundle breaks its signature), or in the settings folder when that's read-only.
Games are recorded into `replays/<profile>` in the settings folder (docs/guides/running.md, "Replays"). A checkout keeps both in the working directory, as before. `vfs_dump.txt` is only written with `--vfs-dump`.
The interface's `Game.prefs` is in the settings folder too. On Windows the engine also reads Forged
Alliance's (`%LOCALAPPDATA%\Gas Powered Games\Supreme Commander Forged Alliance\Game.prefs`, the
FAF client's): whole on the first run, and after that for whatever ours still lacks (key bindings,
interface options, UI mods). It never writes it ([ui.md](../architecture/ui.md#preferences)).

Logging to a file costs nothing measurable: the file is written by `tracing_appender`'s background
thread. Measured 2026-10-08 on Windows, dist build, a 3000-tick 4v4 AI game: 13.6-13.7 s whether the log
went to a file or to `NUL` (3 alternating runs each), and the game wrote 7000 lines (0.9 MB).

The FAF client's Lua is FAF's current release. The engine is developed against a pinned tag
([testing.md](testing.md#game-data)), so release-only differences show up there first. Seen 2026-10-07: release `Prop.lua` reads
`Economy.ReclaimMassMax` on every prop with no `RECLAIMABLE` guard. Props without an `Economy` table
(e.g. `massDeposit01_prop.bp`) then fail `OnCreate` 116 times on Seton's Clutch.

## What the log tells you (bug reports)

Players send `game.log` (beside the program). Besides the engine's usual lines it has:

- **At startup**: `launched` (the arguments the program was run with, as the OS split them, and
  the working directory), `game files` (the init file, the game folder and what found each:
  `--fa`, `settings.ini`, `a Steam library`, ...; the `--vault` folder and the log),
  `system` (build `<version>+<commit>`, OS, CPU, threads, RAM total / free),
  `graphics` (GPU, kind, backend, driver, PCI ids) and `screen` (monitor, size, refresh, scale).
- **Graphics errors** (`target: graphics`): every wgpu validation error, logged instead of
  crashing (wgpu's default aborts); the first 10 in full, then one in 100. A lost GPU device
  (driver reset, GPU removed) is logged too.
- **Crashes** (`target: panic`): the message, where, and a backtrace with function names,
  files and lines, from the symbols shipped with the program (below).
- **Hitches**: `hitch: the game waited for players' turns` with how long and for whom (each
  wait of 20 ms or more); `hitch: slow in the last 10 s` for sim ticks that overran their
  real-time slot and frames over 100 ms (count, worst, when); `hitch: froze` at once for a
  second or more.
- **Every minute in a session** (`target: memory`, `diagnostics::log_memory`): `in use` with
  the process's resident and virtual size (`virtual_mb`: on Windows the commit charge), the
  machine's free and total RAM, the sim's and the interface's Lua heaps, and the GPU's
  allocations (`gpu_allocated_mb`, `gpu_reserved_mb`, `gpu_allocations`: wgpu's allocator
  report on Vulkan and DX12; on Metal the device's allocated size, no count), all in MiB.
- **Every 10 s in a networked game**: `players:` with each player's ping (and spikes, the 99th
  percentile), their machine's top game speed and their input delay, then ours.

## What Lua can reach on disk

- **Sim and interface VMs**: only the VFS (`import`, `doscript`, `DiskFindFiles`, ...). Luau's
  `require` / `package`, which load `.lua` / `.luau` files from any path, are removed
  (`api::remove_disk_access`). FAF never uses them. Native modules were already off (`Lua::new`).
- **Init VM** (FAF's init file, run once to learn the mounts, then dropped): `io.open`, `io.dir`,
  `dofile` read the real file system, as moho's init does. `io.open` is read-only, and it and
  `dofile` only open `.lua` files (FAF reads mods' `mod_info.lua`). `os.remove` does nothing:
  FAF's client `init_faf.lua` empties the real game's shader cache
  (`%LOCALAPPDATA%\Gas Powered Games\Supreme Commander Forged Alliance\cache`) with it.
  Maps and mods never run in this VM; it only lists their folders.

## Building the downloads

```powershell
# Windows: dist\rts-core-engine-<version>-<commit>-windows-<x64|arm64>.zip (this PC's architecture)
powershell -ExecutionPolicy Bypass -File dev\package\package-windows.ps1            # -Profile release for a quicker build
```

```sh
# macOS: dist/rts-core-engine-<version>-<commit>-macos.zip (universal: Apple silicon + Intel)
dev/package/package-macos.sh                 # dist profile, both architectures
dev/package/package-macos.sh release native  # quicker: this Mac's architecture only
```

```sh
# Linux: dist/rts-core-engine-<version>-<commit>-linux-<x64|arm64>.tar.gz (run on Linux; this machine's architecture)
dev/package/package-linux.sh                 # dist profile
dev/package/package-linux.sh release         # quicker
```

All build into `target/package` so the everyday build cache isn't disturbed.

**Symbols.** The `dist` profile keeps line tables (`debug = "line-tables-only"`): function
names, files and lines, for crash backtraces in `game.log` and for reading a player's crash
dump. No types or locals (only a debugger needs those, at ~10x the size). Each platform ships
them where `std`'s backtrace looks: Windows' `rts_core_engine.pdb` beside the exe (the exe
names it without a folder); macOS's `rts-core-engine.dSYM` beside the binary in
`Contents/MacOS` (one for both arches, merged with `lipo`; the binary itself is stripped,
matched to the `.dSYM` by UUID); Linux's inside the binary.

**No build-machine paths.** `trim-paths = "all"` (a nightly `cargo-features` entry) remaps the
paths rustc writes. The C and C++ that build scripts compile (the vendored Luau, PL_MPEG,
ring) get `-g` from the same profile and would record absolute paths, so the macOS and Linux
scripts source `dev/package/build-paths.sh`, which hands clang/GCC `-ffile-prefix-map`s
for the home folder, the cargo registry and the checkout. Every script then runs
`dev/package/check-build-paths.sh` on the package folder before zipping: it fails the build
if any file holds the home folder, the checkout's path or `/<user name>/`. MSVC can't remap
paths: its linker records every object and library by full path in the `.pdb`, and its compiler
every C/C++ source. So Windows packages come from the release workflow, whose runner's paths
(`D:\a\rts-core-engine\...`, `C:\Users\runneradmin\...`) say nothing about anyone and are
allowed there; a Windows package built on a PC of your own fails the check. Each package holds the
program and its symbols, `README.txt` (`dev/package/README.txt`: what to install, first start, where settings live),
`LICENSE.txt` (a copy of the repository's `LICENSE`, the GNU GPL v3; also what `--license`
prints) and `THIRD-PARTY-LICENSES.txt`: the licence notices of every Rust crate the program links
and of the vendored Luau and PL_MPEG. Every package script regenerates it first
with `dev/package/third-party-licenses.sh`, so it always matches `Cargo.lock`; it is not committed
(`.gitignore`). That needs cargo-about: `cargo install --locked --features cli cargo-about@0.9.2`,
the version CI pins (the Windows script runs the generator with Git for Windows' bash). Crates come
from `about.toml`'s accepted licences and targets, the vendored texts from
`dev/package/vendored-licenses/`. CI's [cargo-deny](testing.md#continuous-integration) check fails
a pull request that brings in a crate whose licence isn't on that list.

Each package also holds `stress-tests/`: the stress scripts from `dev/scenes/stress/` that are
worth watching (air, land, air_duel, front), the `stress_63` map under `maps/` (so the folder is its own
`--vault`) and `dev/package/stress-tests/README.txt`, the command for each run from the unpacked
folder. `dev/package/stress-tests.sh` copies them for macOS and Linux; `package-windows.ps1` has the
same list. The headless timing scripts (stress, headon, city, crossing) stay dev-only, as do
`survival_defence.lua` (needs a survival map from the player's vault) and `stress64.lua` (its map
has 64 armies, one over the limit).

- **Windows**: built with `-C target-feature=+crt-static`. Without it the exe needs the VC++
  redistributable (`MSVCP140.dll`, `VCRUNTIME140.dll`), which a fresh PC may not have.
  Beside the exe goes `dxcompiler.dll`, DXC, the shader compiler DirectX 12 then uses
  ([rendering.md](../architecture/rendering.md): without it DX12 falls back to Windows' FXC, about
  10 s slower to start on an RTX 2080 Ti). The script downloads Microsoft's
  [DXC v1.10.2611](https://github.com/microsoft/DirectXShaderCompiler/releases/tag/v1.10.2611)
  zip (`dxc_2026_11_26.zip`, pinned by its SHA-256; a mismatch stops the build), keeps it in
  `target/package/dxc/` so a rebuild doesn't fetch it again, and takes the package's architecture's
  `bin/<x64|arm64>/dxcompiler.dll` (x64 22.5 MB, 9.8 MB more in the zip; arm64 23.8 MB). Since 1.8.2505
  DXC validates and signs with its own validator, so `dxil.dll` isn't needed. Its licence, the
  release's `LICENSE-LLVM.txt` (University of Illinois/NCSA), is appended to the package's
  `THIRD-PARTY-LICENSES.txt` under "Shipped beside the program": only the Windows packages ship it,
  so the shared generator doesn't. To move to a newer DXC, change `$dxcRelease`, `$dxcUrl` and
  `$dxcSha256` together (GitHub shows each release asset's SHA-256) and check DX12 on Windows.
  Beside it goes `dx12-shaders.bin`: every pipeline stage the renderer makes at start-up, compiled
  to DXIL by the same release's `dxc.exe` (`--precompile-dx12-shaders`,
  [rendering.md](../architecture/rendering.md): the exe makes its pipelines on wgpu's noop device,
  so no GPU is needed and CI's runners build it too). DX12 then skips DXC for them as the game
  starts (ready in about 0.9 s instead of 3.4-3.6 s on an RTX 2080 Ti). 104 shaders, optimised as wgpu
  compiles them, with their HLSL and debug info embedded (`-Zi -Qembed_debug`, so a PIX capture
  shows the source): 4.9 MB, 2.6 MB more in the zip, 2 s to compile. DXC runs in the HLSL's
  folder (`target/package/dx12-shaders.hlsl/`, kept to look at) on bare file names, so the debug
  info names no folder of the building machine. `dxcompiler.dll` still ships: mods' mesh shaders
  and anything the file doesn't match compile at run time. The exe is
  unsigned, so SmartScreen warns until a code-signing certificate is used. It's a console program:
  double-clicking it also opens a console window, which shows the log.
- **macOS**: `RTS Core Engine.app` with an `Info.plist` (including `NSLocalNetworkUsageDescription`, needed
  for LAN discovery to be allowed), ad-hoc signed. Gatekeeper asks on first open until it's signed with
  a Developer ID and notarised (an Apple Developer account). Forged Alliance has no Mac version, so
  players copy the Windows install or fetch it with SteamCMD (`+@sSteamCmdForcePlatformType windows`).
- **Windows on Arm** (`windows-arm64`): built natively on an arm64 Windows machine (CI's
  `windows-11-arm` runner). ring (iroh's TLS) needs clang for that target, so a local build needs
  LLVM on `PATH` as well as Visual Studio's ARM64 build tools.
- **Linux**: built on Ubuntu 24.04 (CI's `ubuntu-24.04` runner, `ubuntu-24.04-arm` for arm64; a local build needs
  `build-essential pkg-config libasound2-dev` and rustup), so it needs glibc 2.39 or newer. It links
  ALSA (`libasound.so.2`); Vulkan, X11 and Wayland are loaded at run time. Steam on Linux installs
  Forged Alliance (run through Proton) where `src/install.rs` looks (native, Flatpak and Snap Steam),
  and the FAF client (or faf-linux) keeps FAF's Lua in `~/.faforever`.

## Builds in CI and releases

The workflow is `.github/workflows/release.yml`.

- **Every push to `main`** (and a manual run from the Actions tab, `workflow_dispatch`) runs the
  Linux and Windows package scripts above on GitHub's runners, x64 (`ubuntu-24.04`,
  `windows-latest`) and arm64 (`ubuntu-24.04-arm`, `windows-11-arm`), each leg building natively
  with the `dist` profile and no build cache. The archives appear as artifacts
  (`rts-core-engine-linux`, `rts-core-engine-linux-arm64`, `rts-core-engine-windows`,
  `rts-core-engine-windows-arm64`) on the run's summary page, kept 30 days.
  Pull requests never run it.
- **macOS is off by default**: GitHub's arm64 Mac runners are often at capacity (a job waits 15
  minutes, then is cancelled), and a missing leg would block the release. A manual run with the
  `macos` box ticked (`gh workflow run release.yml --ref main -f macos=true`) adds a `macos-latest`
  leg building the universal binary (artifact `rts-core-engine-macos`). Otherwise build it locally
  with `dev/package/package-macos.sh` and attach it to the release:
  `gh release upload v0.1.0 dist/rts-core-engine-*-macos.zip`.
- The Linux leg also runs the built binary's `--dump-api` and uploads the Lua type files
  (`sim`/`user` `.d.luau` and EmmyLua `.lua`, see [lua-api-types.md](lua-api-types.md)) as another
  artifact, `rts-core-engine-lua-api` (`rts-core-engine-<version>-<commit>-lua-api.zip`).
  The zip also holds the API browser (`index.html`, `api.json`), and a build of `main` publishes
  it to GitHub Pages (the `api-docs` job). Pages must be turned on with "GitHub Actions" as its
  source, and the `github-pages` environment must allow `main` to deploy.
- **A pull request into `main`** must raise the version (`.github/workflows/version-bump.yml`): the
  `Cargo.toml` version on the branch has to be higher than `main`'s, with `Cargo.lock` agreeing
  (`cargo update -p rts-core-engine` after editing it). Make the `version bump` check required for
  `main` in the repository's branch protection to block merges without one.
- **A `v*` tag** builds the same and then creates a GitHub release for that tag holding the Linux
  and Windows archives (x64 and arm64) and the Lua API zip (add the macOS zip by hand, above), with notes generated from the merged PRs. To cut one, from an up-to-date `main`:
  `git tag v0.1.0 && git push origin v0.1.0`.
- A tag with a `-` in it (`v0.2.0-rc1`) is published as a **prerelease**. The updater never offers one.
- A release also gets the installers (`install.sh`, `install.ps1`, `install-windows.bat`) and
  `update-policy.json`, straight from `dev/package/`. Players' copies find the release, and their
  file in it, by the names above: renaming an archive cuts older versions off from updating
  ([updating.md](updating.md)).

The builds are unsigned as before (macOS ad-hoc). Each leg installs cargo-about (pinned) and
regenerates `THIRD-PARTY-LICENSES.txt`, so nothing needs regenerating before tagging.

## Not done yet

- Code signing (Windows certificate; Apple Developer ID + notarisation), an app icon, and hiding the
  console window on Windows (`windows_subsystem = "windows"` plus attaching to a parent console for
  `--help`).
