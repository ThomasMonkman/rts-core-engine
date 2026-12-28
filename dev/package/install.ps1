# Installs RTS Core Engine on Windows from its newest release: picks the download
# for this PC (x64 or Arm), checks it against the SHA-256 GitHub gives, unpacks it
# into your user's programs folder (no administrator rights, and the engine can
# update itself there) and adds it to the Start menu and the desktop.
# Attached to every release; install-windows.bat runs it with a double-click.
#
#   irm https://github.com/ThomasMonkman/rts-core-engine/releases/latest/download/install.ps1 | iex
#
# To remove it, delete the folder it names at the end and the two shortcuts.
# See docs/guides/updating.md.
param(
    # Where to install (default: %LOCALAPPDATA%\Programs\RTS Core Engine).
    [string]$Dir,
    # Instead of this PC's own.
    [string]$Arch,
    [switch]$NoShortcuts,
    [switch]$NoStart
)
# (In a block of its own: `iex` runs this in the caller's session, whose
# settings stay as they are, and an error must not close its window.)
& {
    $ErrorActionPreference = "Stop"
    # Windows PowerShell 5.1 draws its progress bar so often that it slows a
    # download several times over.
    $ProgressPreference = "SilentlyContinue"
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $repo = "ThomasMonkman/rts-core-engine"

    if (-not $Arch) {
        # The machine's, also when this PowerShell is an x64 one on an Arm PC.
        $machine = (Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment").PROCESSOR_ARCHITECTURE
        $Arch = switch ($machine) { "AMD64" { "x64" } "ARM64" { "arm64" } default { throw "there's no download for this kind of PC ($machine)" } }
    }
    if (-not $Dir) { $Dir = Join-Path $env:LOCALAPPDATA "Programs\RTS Core Engine" }

    Write-Host "Looking up the newest release..."
    $release = Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest" -Headers @{ "User-Agent" = "rts-core-engine-installer" }
    $asset = $release.assets | Where-Object { $_.name -like "rts-core-engine-*-windows-$Arch.zip" } | Select-Object -First 1
    if (-not $asset) { throw "release $($release.tag_name) has no download for Windows $Arch (see https://github.com/$repo/releases)" }
    if ("$($asset.digest)" -notmatch "^sha256:([0-9a-f]{64})$") { throw "GitHub gives no SHA-256 for $($asset.name), so it can't be checked" }
    $sha256 = $Matches[1]

    $work = Join-Path ([IO.Path]::GetTempPath()) "rts-core-engine-install-$PID"
    New-Item -ItemType Directory -Force $work | Out-Null
    try {
        $zip = Join-Path $work $asset.name
        Write-Host ("Downloading {0} ({1:N0} MB)..." -f $asset.name, ($asset.size / 1MB))
        Invoke-WebRequest $asset.browser_download_url -OutFile $zip -UseBasicParsing
        $got = (Get-FileHash -Algorithm SHA256 $zip).Hash
        if ($got -ne $sha256) { throw "the download is damaged (SHA-256 $got, expected $sha256)" }

        Write-Host "Unpacking..."
        Expand-Archive $zip (Join-Path $work "new")
        $new = Get-ChildItem (Join-Path $work "new") -Directory | Select-Object -First 1
        $program = Join-Path $Dir "rts-core-engine.exe"
        # Over an older copy: its logs, restore points and your own files stay.
        New-Item -ItemType Directory -Force $Dir | Out-Null
        try {
            Copy-Item (Join-Path $new.FullName "*") $Dir -Recurse -Force
        } catch [IO.IOException] {
            throw "couldn't write to $Dir (close RTS Core Engine if it's running): $($_.Exception.Message)"
        }
    } finally {
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    }

    if (-not $NoShortcuts) {
        $shell = New-Object -ComObject WScript.Shell
        foreach ($folder in [Environment]::GetFolderPath("Programs"), [Environment]::GetFolderPath("Desktop")) {
            $link = $shell.CreateShortcut((Join-Path $folder "RTS Core Engine.lnk"))
            $link.TargetPath = $program
            $link.WorkingDirectory = $Dir
            $link.Description = "A Supreme Commander: Forged Alliance engine"
            $link.Save()
        }
    }

    Write-Host ""
    Write-Host "Installed $($release.tag_name) in $Dir"
    Write-Host "It finds Forged Alliance and the FAF client by itself, and asks for what it can't find."
    Write-Host "It offers new versions from its main menu."
    if (-not $NoStart) { Start-Process $program -WorkingDirectory $Dir }
}
