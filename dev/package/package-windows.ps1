# Builds the Windows download: dist/rts-core-engine-<version>-<commit>-windows-<arch>.zip
# (<arch> is x64 or arm64, the toolchain's host: build on the machine it's for),
# holding rts-core-engine.exe (the C runtime linked in, so no VC++ redistributable
# is needed), dxcompiler.dll (DXC, DirectX 12's shader compiler), dx12-shaders.bin
# (the engine's DX12 shaders, precompiled), README.txt,
# LICENSE.txt, THIRD-PARTY-LICENSES.txt and stress-tests\. See docs/guides/packaging.md.
#
#   powershell -ExecutionPolicy Bypass -File dev\package\package-windows.ps1 [-Profile dist|release]
param([string]$Profile = "dist")
$ErrorActionPreference = "Stop"
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
Set-Location $repo

# The licence notices, regenerated on every build so they match Cargo.lock
# (first: it fails fast without cargo-about). The generator is a shell script:
# run it with Git for Windows' bash (not WSL's, which `bash` may find first).
$gitBash = "$env:ProgramFiles\Git\bin\bash.exe"
if (-not (Test-Path $gitBash)) { throw "Git for Windows' bash is needed for the licence notices (looked for $gitBash)" }
& $gitBash dev/package/third-party-licenses.sh
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$commit = (git rev-parse --short HEAD).Trim()
$hostTriple = (rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
$arch = switch -Wildcard ($hostTriple) {
    "x86_64-*" { "x64" }
    "aarch64-*" { "arm64" }
    default { throw "unsupported host: $hostTriple" }
}
$name = "rts-core-engine-$version-$commit-windows-$arch"

# A target folder of its own: the static C runtime changes every crate's
# build, which would otherwise throw away the everyday build's cache.
$env:CARGO_TARGET_DIR = "$repo\target\package"
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --profile $Profile --bin rts-core-engine
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$dir = if ($Profile -eq "dev") { "debug" } else { $Profile }
$exe = "$env:CARGO_TARGET_DIR\$dir\rts-core-engine.exe"
# The symbols (line tables: Cargo.toml's dist profile). The exe names its .pdb
# without a folder, so a crash's backtrace finds it beside the exe.
$pdb = "$env:CARGO_TARGET_DIR\$dir\rts_core_engine.pdb"

# DXC, the shader compiler DirectX 12 uses when it's beside the program
# (src/hardware.rs `dx12_compiler_for`; without it, Windows' FXC: ~10 s more to
# start): dxcompiler.dll from Microsoft's release, pinned by its SHA-256. The
# zip is kept in target\package\dxc, so a rebuild doesn't fetch it again.
$dxcRelease = "v1.10.2611"
$dxcUrl = "https://github.com/microsoft/DirectXShaderCompiler/releases/download/$dxcRelease/dxc_2026_11_26.zip"
$dxcSha256 = "C3A3A2AE487B80907671EB2B141749A875FE316F50DE228D1BF20EB96374F113"
$dxcDir = "$env:CARGO_TARGET_DIR\dxc"
$dxcZip = "$dxcDir\dxc-$dxcRelease.zip"
New-Item -ItemType Directory -Force $dxcDir | Out-Null
if (-not (Test-Path $dxcZip) -or (Get-FileHash -Algorithm SHA256 $dxcZip).Hash -ne $dxcSha256) {
    curl.exe -fsSL --retry 3 -o "$dxcZip.part" $dxcUrl
    if ($LASTEXITCODE -ne 0) { throw "downloading DXC ($dxcUrl) failed" }
    $got = (Get-FileHash -Algorithm SHA256 "$dxcZip.part").Hash
    if ($got -ne $dxcSha256) {
        Remove-Item "$dxcZip.part"
        throw "DXC download $dxcUrl has SHA-256 $got, expected $dxcSha256"
    }
    Move-Item -Force "$dxcZip.part" $dxcZip
}
$dxcFiles = "$dxcDir\$dxcRelease"
Remove-Item -Recurse -Force $dxcFiles -ErrorAction SilentlyContinue
New-Item -ItemType Directory $dxcFiles | Out-Null
# The whole zip: its paths use `\` (v1.10) or `/` (v1.8), and a member pattern
# matches only one. LICENSE-LLVM.txt covers every file but d3d12shader.h (MIT).
tar.exe -x -f $dxcZip -C $dxcFiles
if ($LASTEXITCODE -ne 0) { throw "extracting $dxcZip failed" }
if (-not (Test-Path "$dxcFiles\bin\$arch\dxcompiler.dll")) { throw "no bin\$arch\dxcompiler.dll in $dxcZip" }

# DX12's shaders, precompiled with that release's dxc.exe (the exe writes each
# pipeline stage's HLSL as wgpu would, on wgpu's noop device: no GPU needed),
# so DX12 skips compiling them as the game starts (src/render/dx12_shaders.rs).
$dx12Shaders = "$env:CARGO_TARGET_DIR\dx12-shaders.bin"
& $exe --precompile-dx12-shaders "$dxcFiles\bin\$arch\dxc.exe" $dx12Shaders
if ($LASTEXITCODE -ne 0) { throw "precompiling the DX12 shaders failed" }

$out = "$repo\dist\$name"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
New-Item -ItemType Directory $out | Out-Null
Copy-Item $exe "$out\rts-core-engine.exe"
Copy-Item $pdb "$out\rts_core_engine.pdb"
Copy-Item "$dxcFiles\bin\$arch\dxcompiler.dll" "$out\dxcompiler.dll"
Copy-Item $dx12Shaders "$out\dx12-shaders.bin"
Copy-Item "$repo\dev\package\README.txt" "$out\README.txt"
Copy-Item "$repo\LICENSE" "$out\LICENSE.txt"
# Play FAF / FAF Co-op / LOUD / Base Game.bat: --game-type in one double-click.
Copy-Item "$repo\dev\package\launchers\windows\*.bat" $out
# The notices, then DXC's (only the Windows packages ship it), with the
# generator's LF line endings.
$dxcNotice = @(
    "",
    "Shipped beside the program (Windows packages)",
    "=============================================",
    "",
    "------------------------------------------------------------------------------",
    "dxcompiler.dll: the DirectX Shader Compiler (DXC) $dxcRelease, DirectX 12's shader compiler.",
    "Microsoft's release build, unmodified, from https://github.com/microsoft/DirectXShaderCompiler",
    "(the release's LICENSE-LLVM.txt, which covers every file of it but d3d12shader.h).",
    "",
    ""
) -join "`n"
$dxcLicence = [IO.File]::ReadAllText("$dxcFiles\LICENSE-LLVM.txt") -replace "`r`n", "`n"
$notices = [IO.File]::ReadAllText("$repo\dev\package\THIRD-PARTY-LICENSES.txt") + $dxcNotice + $dxcLicence
[IO.File]::WriteAllText("$out\THIRD-PARTY-LICENSES.txt", $notices)
# The stress tests: scripts, their maps (the folder is its own --vault) and a
# README. Keep the list in step with stress-tests.sh.
$stress = "$out\stress-tests"
New-Item -ItemType Directory "$stress\maps" | Out-Null
foreach ($s in "air", "land", "air_duel", "front") {
    Copy-Item "$repo\dev\scenes\stress\$s.lua" "$stress\$s.lua"
}
foreach ($m in "dev\vault\maps\stress_63") {
    Copy-Item -Recurse "$repo\$m" "$stress\maps\"
}
Copy-Item "$repo\dev\package\stress-tests\README.txt" "$stress\README.txt"
# No paths from the build machine (home folder, user name) in what ships.
& $gitBash dev/package/check-build-paths.sh "dist/$name"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
# tar.exe (Windows 10+) writes a standard zip; PowerShell 5's Compress-Archive
# stores `\` in paths, which unzips as odd file names on macOS and Linux.
Remove-Item "$out.zip" -ErrorAction SilentlyContinue
tar.exe -a -c -f "$out.zip" -C "$repo\dist" $name
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Output "$out.zip"
