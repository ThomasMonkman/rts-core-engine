# Installing and updating

Players get the engine from the [releases page](https://github.com/ThomasMonkman/rts-core-engine/releases):
with an installer script, or by unpacking the download for their system anywhere
([packaging.md](packaging.md) says what's in it). From then on it updates itself from the main menu.

| Code | What it does |
|---|---|
| `dev/package/install.sh`, `install.ps1`, `install-windows.bat` | The installers, attached to every release |
| `src/update/release.rs` | What the newest release is, which file is for this machine, the update policy |
| `src/update/apply.rs` | Unpacking, the restore point, swapping files, undoing it |
| `src/update/restart.rs` | Restarting into the new version and finding out whether it works |
| `src/update/mod.rs` | The steps in order, the state the interface reads, `update.log` |
| `src/ui/updater.rs` | The natives (`__update_status`, ...) |
| `src/lua_overrides/lua/ui/menus/updater.lua` | The dialogs, made of the game's own panel, buttons and progress bar |

## What the player sees

- **Main menu**: two seconds after it opens, the engine asks GitHub for the newest release (at most
  every half hour). A newer one is offered with what changed: Update, Not Now (until the next start) or
  Skip Version (until the one after it). Off with Options, Interface, Check for Updates.
- **Extras, Updates** looks whenever it's clicked, and has Roll Back.
- **Update**: progress, speed and time left, then each step as it's done, then a restart with the same
  options. The new version says it's there, with Roll Back beside OK.
- **`--update` / `--rollback`** do the same from a terminal, for when the main menu doesn't come up.

The dialogs need FAF's code. On LOUD's and the base game's nothing is offered: use `--update`.

## Which copies update themselves

An unpacked download running under its own name (`rts-core-engine`, with `THIRD-PARTY-LICENSES.txt`
beside it), in a folder that can be written. Not:

- a build from source: Extras, Updates still says whether there's a newer release;
- the program standing in for `bin/SupremeCommander.exe` or run by the FAF client: whoever put it there
  updates it;
- a copy in a read-only folder (Program Files): it gets the release page's address. The installers use a
  folder of the player's own for that reason.

## The steps of an update

Each is a line in the dialog and in `update.log`; a failure before the restart leaves the old version as
it was.

1. **Download** the file for this system (`-windows-x64.zip`, ...) into memory.
2. **Check** its size and SHA-256 against what GitHub's API says of the file (`digest`, which GitHub works
   out itself, so files added to a release by hand have it too). Files must come from the repository's
   own releases.
3. **Unpack** into `updates/new`, refusing paths that leave it.
4. **Test**: the new program is run with `--version` before anything is replaced. A system it can't run
   on (an older glibc, a missing library, a virus scanner that blocks it) shows here.
5. **Restore point**: `updates/restore/<old version>/` gets `point.json` (what will be replaced), then
   copies of `Game.prefs` and `settings.ini`.
6. **Install**: each file the new version has is moved from the program's folder to the restore point,
   and the new one moved in, the program itself last. Files the download doesn't have (logs, the
   player's own) stay where they are.
7. **Restart**. The old program stays, without a window, until the new one reaches the main menu.

Files are moved, not copied: it takes no time, and Windows lets a running program be renamed but not
overwritten.

### When it goes wrong

| What | Then |
|---|---|
| Any step up to Install fails | What was moved is moved back. The dialog says why, with Try Again and Copy Details |
| The computer goes off while installing | The next start finds `"stage": "installing"` in `updates/state.json` and moves everything back before doing anything else |
| The new version ends before the main menu | The old one, still there, asks (in a system dialog) whether to go back. Its log is kept as `game-failed-<version>.log` |
| Nobody was watching (the player killed both) | The new version's second start without having reached the menu asks the same |
| It starts, but plays wrong | Extras, Updates, Roll Back |

Going back restores the program's files. The settings are restored too when the new version never worked;
later they stay as the player has them since. Saved games and replays are never touched, but a game saved
in a newer version may not load in an older one. The version gone back from isn't offered again; the next
one is. The last two versions are kept (`KEEP`), about 250 MB each on Windows, most of it the symbols.

## Making an update required

Peers with different builds never play together: the network handshake compares the version and commit
([networking.md](../architecture/networking.md)). So a new release is already "required" to play with
someone who has it. The update policy is for the rest: versions nobody should be playing online with any
more, even among themselves (a desync, a change to the relays).

`dev/package/update-policy.json` is attached to each release, and the newest release's counts:

```json
{
  "minimum_online": "0.6.0",
  "reason": "0.5.x desyncs when a transport dies with units aboard."
}
```

A version below `minimum_online` gets "Update Required" at the main menu and in place of the Multiplayer
screen, with the reason. Skirmish, replays and saved games still work ("Play Offline").

- **With a release**: raise `minimum_online` (to the new version to force everyone onto it) in the pull
  request that bumps the version. A test keeps it from being above the version it ships with, which
  nobody could update out of.
- **Afterwards**, for a release that turned out bad: `gh release upload v0.6.0 update-policy.json --clobber`.
- If GitHub can't be reached nobody is blocked: a LAN game without internet has to work. It isn't a
  security measure either, as anyone can build the engine without it.

## The installers

They pick the download for the machine, check its SHA-256 and unpack it where the player can write:

| System | Command | Goes to |
|---|---|---|
| Windows | `install-windows.bat` (double-click), or `irm <release>/install.ps1 \| iex` | `%LOCALAPPDATA%\Programs\RTS Core Engine`, with Start menu and desktop shortcuts |
| Linux | `curl -fsSL <release>/install.sh \| sh` | `~/.local/share/rts-core-engine`, with an applications menu entry |
| macOS | the same | `/Applications`, or `~/Applications` |

`<release>` is `https://github.com/ThomasMonkman/rts-core-engine/releases/latest/download`. Run again
they put the newest version over the old one. Finding Forged Alliance and FAF's code is left to the
engine's first start ([packaging.md](packaging.md#finding-the-games-files-srcinstallrs)). The Windows
installer picks the arm64 build on an Arm PC.

## Trying it out

`RTS_UPDATE_URL=http://127.0.0.1:8000/` asks a server of your own instead of GitHub: `latest` is the
JSON of `api.github.com/repos/<repo>/releases/latest`, and every file's address must start with the same
URL. The program must look like an unpacked download (above) to install anything. `cargo test update::`
covers the rest: the real steps against a local server, an update cut short after every single move, a
program replaced while it runs, and going back.

## Limits

- The downloads aren't signed. The SHA-256 is as trustworthy as the GitHub account the release came from.
- On macOS the app replaces itself in Applications. Being ad-hoc signed, macOS may ask for (or refuse)
  the App Management permission; the update then fails and nothing changes. Restore points are in the
  settings folder there.
- The restart into the version before is a system dialog, not one of the game's: when it's needed, the
  version that would draw it is the one that doesn't start.
