# Build Fan Curves and install it outside the source checkout, then (re)start it.
# In a downloaded release the programs lie beside this file, and nothing is built.
#
#   First install:  run from an ELEVATED PowerShell. Registering the two logon
#                   tasks (hidden elevated daemon, ordinary-privilege tray)
#                   needs administrator.
#   Update:         no elevation needed. The tasks already point at the install
#                   directory, so the script only swaps the files and restarts
#                   the tasks.
#
# An update is only kept when the new daemon proves that it drives the fans
# ("fan-daemon --check": every command and every output read back from the
# hardware, twelve ticks in a row). Otherwise the version that ran before comes
# back by itself. It stays in the folder "previous" until the next update:
#
#   Go back by hand:  install.ps1 -Undo
#
# Between the daemon's shutdown and its restart the fans are on the BIOS curve,
# the same safe state as Pause. The profile in %APPDATA%\FanCurves is not
# touched; a copy of it goes into "previous" too.
#
# This file is ASCII: PowerShell 5.1 reads anything else wrongly.
#
# CmdletBinding makes an unknown option an error. Without it PowerShell drops
# a mistyped -Undo, and the script would install.
[CmdletBinding()]
param([switch]$SkipBuild, [switch]$Undo)
$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
$packaged = Test-Path -LiteralPath (Join-Path $PSScriptRoot 'fan-daemon.exe')
$built = if ($packaged) { $PSScriptRoot } else { Join-Path $repo 'target\release' }
$install = Join-Path $env:LOCALAPPDATA 'Programs\FanCurvesRust'
$previous = Join-Path $install 'previous'
$profileFile = Join-Path $env:APPDATA 'FanCurves\profile.json'
$daemon = Join-Path $install 'fan-daemon.exe'
$binaries = 'fan-daemon.exe', 'fan-tray.exe', 'fan-ui.exe'
$launchers = 'register-autostart.ps1', 'start-daemon.vbs'
# Only a release has them. What is inside the programs must come with its license.
$licenses = 'LICENSE', 'THIRD-PARTY.txt'
$tasks = 'FanCurvesDaemon', 'FanCurvesTray'
$checkSeconds = 45
# Asks the daemon's guardian to end, see Stop-Daemon.
$stopRequest = Join-Path $install 'fan-daemon.stop'
# There while the installed version has not passed its check.
$unproven = Join-Path $install 'unproven'

# True when both logon tasks exist and start something inside $install.
function Test-TasksRegistered {
    foreach ($name in $tasks) {
        $task = Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue
        if (-not $task) { return $false }
        $action = $task.Actions | Select-Object -First 1
        $commandLine = "$($action.Execute) $($action.Arguments)"
        if ($commandLine.IndexOf($install + '\', [StringComparison]::OrdinalIgnoreCase) -lt 0) {
            return $false
        }
    }
    return $true
}

function Start-Stack {
    foreach ($name in $tasks) {
        # A task that still ends would swallow the new start.
        for ($i = 0; $i -lt 20 -and (Get-ScheduledTask -TaskName $name).State -eq 'Running'; $i++) {
            Start-Sleep -Milliseconds 250
        }
        & schtasks.exe /Run /TN $name | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "The $name task did not start." }
    }
}

# Run a program without a window. Returns its exit code and what it said; with
# a redirection PowerShell 5.1 would turn its error output into exceptions.
function Invoke-Tool([string]$file, [string]$arguments) {
    $info = New-Object System.Diagnostics.ProcessStartInfo $file, $arguments
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    $info.StandardErrorEncoding = [Text.Encoding]::UTF8
    $process = [System.Diagnostics.Process]::Start($info)
    $errors = $process.StandardError.ReadToEndAsync()
    $output = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    return @{ Code = $process.ExitCode; Text = ($output + $errors.Result).Trim() }
}

function Test-Daemon([string]$client) {
    return (Invoke-Tool $client '--send ping').Code -eq 0
}

# True while a program runs from this file: Windows lets nobody write to it then.
function Test-InUse([string]$file) {
    if (-not (Test-Path -LiteralPath $file)) { return $false }
    try {
        [IO.File]::Open($file, 'Open', 'ReadWrite', 'None').Close()
        return $false
    } catch {
        return $true
    }
}

# Over IPC, so that the daemon hands the fans back before its file is replaced.
# A daemon that crashes at every start never answers. This script has no right
# to end it, but its guardian looks for a file beside the program.
function Stop-Daemon([string]$client) {
    if (Test-Daemon $client) {
        $null = Invoke-Tool $client '--send shutdown'
        for ($i = 0; $i -lt 40 -and (Test-InUse $daemon); $i++) { Start-Sleep -Milliseconds 500 }
    }
    if (Test-InUse $daemon) {
        Set-Content -LiteralPath $stopRequest -Value 'the installer asks for the end'
        for ($i = 0; $i -lt 120 -and (Test-InUse $daemon); $i++) { Start-Sleep -Milliseconds 500 }
        Remove-Item -LiteralPath $stopRequest -ErrorAction SilentlyContinue
    }
    if (Test-InUse $daemon) { throw 'The running daemon did not end.' }
}

# The tray and the window, but only the ones from the install directory. One
# with more rights than this script stays, and Copy-Files knows a way.
function Stop-Clients {
    Get-CimInstance Win32_Process | Where-Object {
        $_.Name -in @('fan-tray.exe', 'fan-ui.exe') -and
        $_.ExecutablePath -and
        $_.ExecutablePath.StartsWith($install + '\', [StringComparison]::OrdinalIgnoreCase)
    } | ForEach-Object {
        $process = Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue
        try {
            Stop-Process -InputObject $process
            $null = $process.WaitForExit(10000)
        } catch {
            # It has ended by itself, or it may not be stopped from here.
        }
    }
}

function Copy-Files([string[]]$files, [string]$to) {
    New-Item -ItemType Directory -Path $to -Force | Out-Null
    foreach ($file in $files) {
        $target = Join-Path $to (Split-Path -Leaf $file)
        # A process that has just ended can hold its file for a moment.
        for ($attempt = 1; ; $attempt++) {
            try {
                Copy-Item -LiteralPath $file -Destination $target -Force
                break
            } catch [System.IO.IOException] {
                if ($attempt -eq 20 -and $target -notlike '*\fan-daemon.exe') {
                    # A running program can be renamed, and the new one takes
                    # its place. Not the daemon: its guardian would go on with
                    # whatever has the name.
                    Move-Item -LiteralPath $target -Destination "$target.$([Guid]::NewGuid().ToString('N')).old"
                    Write-Output "$(Split-Path -Leaf $target) still runs; close it to get the new version."
                } elseif ($attempt -ge 20) {
                    throw
                } else {
                    Start-Sleep -Milliseconds 250
                }
            }
        }
    }
}

# The daemon answers within a second or two; give a slow PC twenty.
function Wait-Daemon([string]$client) {
    for ($i = 0; $i -lt 40; $i++) {
        if (Test-Daemon $client) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return $false
}

# What an installed daemon says about itself and its fans; Good = keep it.
function Get-Verdict([string]$daemon) {
    if (-not (Wait-Daemon $daemon)) {
        return @{ Good = $false; Text = 'The new daemon did not come up.' }
    }
    $ping = (Invoke-Tool $daemon '--send ping').Text | ConvertFrom-Json
    if ($ping.simulated) {
        return @{ Good = $false; Text = 'A simulated daemon answered in place of the real one.' }
    }
    $check = Invoke-Tool $daemon "--check $checkSeconds"
    return @{ Good = ($check.Code -eq 0); Text = $check.Text }
}

function Restore-Previous {
    $files = @($binaries + $launchers | ForEach-Object { Join-Path $previous $_ } | Where-Object { Test-Path $_ })
    if (-not ($files -like '*fan-daemon.exe')) { throw "There is no earlier version in $previous" }
    $client = Join-Path $previous 'fan-daemon.exe'
    try {
        Stop-Daemon $client
        Stop-Clients
        Copy-Files $files $install
        Remove-Item -LiteralPath $unproven -ErrorAction SilentlyContinue
    } finally {
        # Whatever went wrong: the fans must not be left without a daemon.
        Start-Stack
    }
    if (-not (Wait-Daemon $client)) { throw "The earlier version is back in $install, but its daemon does not answer." }
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$elevated = ([Security.Principal.WindowsPrincipal]$identity).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $elevated -and -not (Test-TasksRegistered)) {
    # fan-setup looks for this exit code and starts itself again with the rights.
    [Console]::Error.WriteLine('The logon tasks are not registered yet. Run this script once from an elevated PowerShell.')
    exit 5
}
if ($Undo) {
    Restore-Previous
    Write-Output "The version before the last update runs again: $((Invoke-Tool $daemon '--send ping').Text)"
    return
}

if ($built -eq $install) { throw "Unzip the download to another place than $install, and run it from there." }
if (-not $SkipBuild -and -not $packaged) {
    if (-not (Test-Path $cargo)) { throw "Cargo was not found at $cargo" }
    & $cargo build --release --manifest-path (Join-Path $repo 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed; the installation was not touched.' }
}
foreach ($name in $binaries) {
    if (-not (Test-Path (Join-Path $built $name))) { throw "Missing build output: $name" }
}

Get-ChildItem -Path $install -Filter '*.old' -ErrorAction SilentlyContinue |
    Remove-Item -ErrorAction SilentlyContinue
# A version that never passed its check, or that runs and does not answer, is
# nothing to go back to. The one before it stays the way back then.
$broken = (Test-Path $unproven) -or ((Test-InUse $daemon) -and -not (Wait-Daemon $daemon))
if ((Test-Path $daemon) -and -not $broken) {
    $old = @($binaries + $launchers | ForEach-Object { Join-Path $install $_ } | Where-Object { Test-Path $_ })
    if (Test-Path $profileFile) { $old += $profileFile }
    Copy-Files $old $previous
}
$canGoBack = Test-Path (Join-Path $previous 'fan-daemon.exe')
# Commands go through a copy that is known to work and that no later step
# replaces: the new one can be what is broken.
$client = Join-Path $(if ($canGoBack) { $previous } else { $built }) 'fan-daemon.exe'
try {
    Stop-Daemon $client
} catch {
    Start-Stack # in case it still ends
    throw "$_ Nothing was changed."
}
try {
    Stop-Clients
    New-Item -ItemType Directory -Path $install -Force | Out-Null
    Set-Content -LiteralPath $unproven -Value 'This version has not passed its check yet.'
    Copy-Files (@($binaries | ForEach-Object { Join-Path $built $_ }) +
        @($launchers | ForEach-Object { Join-Path $PSScriptRoot $_ }) +
        @($licenses | ForEach-Object { Join-Path $PSScriptRoot $_ } | Where-Object { Test-Path $_ })) $install
    if ($elevated) {
        $registered = Invoke-Tool $daemon '--install-autostart'
        if ($registered.Code -ne 0) { throw "Could not register the logon tasks. $($registered.Text)" }
    }
    Start-Stack
    Write-Output "Installed. Watching whether the new daemon really drives the fans (up to $checkSeconds s)."
    $verdict = Get-Verdict $daemon
} catch {
    $verdict = @{ Good = $false; Text = "$_" }
}

if (-not $verdict.Good) {
    if (-not $canGoBack) { throw "Installed in $install, but it does not work yet: $($verdict.Text)" }
    Restore-Previous
    throw "The new version did not pass its check, so the one before runs again. What was wrong: $($verdict.Text)"
}
Remove-Item -LiteralPath $unproven

# Per-user Start-menu entry. Rewritten on every run, so it always points at
# the install directory.
$shortcutPath = Join-Path ([Environment]::GetFolderPath('Programs')) 'Fan Curves.lnk'
$ui = Join-Path $install 'fan-ui.exe'
$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcutPath)
$shortcut.TargetPath = $ui
$shortcut.WorkingDirectory = $install
$shortcut.IconLocation = "$ui,0"
$shortcut.Description = 'Fan Curves: MacBook-like fan control'
$shortcut.Save()

Write-Output $verdict.Text
Write-Output "Fan Curves is installed in $install"
if ($canGoBack) { Write-Output 'The version before it is kept; "install.ps1 -Undo" brings it back.' }
