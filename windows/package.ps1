# Make the two files of a GitHub release:
#   target\FanCurves-Setup.exe              the installer, one file. Its name has
#                                           no version: the download button in the
#                                           README always points at this name.
#   target\FanCurves-<version>-win-x64.zip  the same programs with install.ps1
#
# The programs in it differ from an ordinary build in two things:
#   - The C runtime is inside. An ordinary build needs vcruntime140.dll, which
#     is on a PC with a compiler and missing on many others.
#   - Panic messages carry no path of the user who built them.
# Both are checked at the end, because a flag that no longer works says nothing.
#
# The build goes into target\package, so it never replaces target\release.
# This file is ASCII: PowerShell 5.1 reads anything else wrongly.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$cargo = Join-Path $cargoHome 'bin\cargo.exe'
$manifest = Join-Path $repo 'Cargo.toml'
$version = (Select-String -LiteralPath $manifest -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$name = "FanCurves-$version-win-x64"
$target = Join-Path $repo 'target\package'
$stage = Join-Path $target $name
$zip = Join-Path $repo "target\$name.zip"
$setup = Join-Path $repo 'target\FanCurves-Setup.exe'
$binaries = 'fan-daemon.exe', 'fan-tray.exe', 'fan-ui.exe'

$flags = '-Ctarget-feature=+crt-static', "--remap-path-prefix=$env:USERPROFILE=~"
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f

function Assert-Clean([string]$file) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($file))
    foreach ($unwanted in 'vcruntime140', $env:USERPROFILE) {
        if ($text.IndexOf($unwanted, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "$file contains $unwanted" }
    }
}

& $cargo build --release --locked --manifest-path $manifest --target-dir $target --workspace --exclude fan-setup
if ($LASTEXITCODE -ne 0) { throw 'The release build failed.' }
foreach ($file in $binaries) { Assert-Clean (Join-Path $target "release\$file") }

if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse }
New-Item -ItemType Directory -Path $stage | Out-Null
$files = @($binaries | ForEach-Object { Join-Path $target "release\$_" }) +
    @('install.ps1', 'register-autostart.ps1', 'start-daemon.vbs', 'INSTALL.txt' | ForEach-Object { Join-Path $PSScriptRoot $_ }) +
    @(Join-Path $repo 'LICENSE')
Copy-Item -LiteralPath $files -Destination $stage

# The licenses of everything that is inside the programs.
$notices = New-Object System.Text.StringBuilder
$rule = '=' * 78
$null = $notices.AppendLine(@"
Fan Curves is under the MIT license (LICENSE). It contains the work of others.

fan-daemon.exe has the signed PawnIO modules LpcIO and AMDFamily17 inside, from
https://github.com/namazso/PawnIO.Modules (release 0.2.10), under the GNU Lesser
General Public License 2.1. Their source is there; the source of Fan Curves, to
build it with other modules, is at https://github.com/qqubica/fan-curves. The
text of that license is at the end of this file.

All programs contain the Rust standard library
(https://github.com/rust-lang/rust, MIT or Apache-2.0) and these packages:
"@)
$packages = & $cargo tree --locked --manifest-path $manifest --workspace --edges 'normal,no-proc-macro' --prefix none --target x86_64-pc-windows-msvc --format '{p}|{l}'
if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed.' }
foreach ($line in ($packages -replace ' \(\*\)$' | Sort-Object -Unique)) {
    if ($line -notmatch '^(\S+) v([^\s|]+)[^|]*\|(.+)$' -or $line -like 'fan-*') { continue }
    $id = "$($Matches[1])-$($Matches[2])"
    $license = $Matches[3]
    $folder = Get-Item -Path (Join-Path $cargoHome "registry\src\*\$id") | Select-Object -First 1
    $texts = @(Get-ChildItem -LiteralPath $folder.FullName -File | Where-Object { $_.Name -match '^(licen[cs]e|copying|unlicense)' })
    $mit = @($texts | Where-Object { $_.Name -match 'mit' })
    if ($mit) { $texts = $mit }
    $null = $notices.AppendLine("$([Environment]::NewLine)$rule$([Environment]::NewLine)$id ($license)$([Environment]::NewLine)")
    foreach ($text in $texts) { $null = $notices.AppendLine([IO.File]::ReadAllText($text.FullName).Trim()) }
}
$lesser = [IO.File]::ReadAllText((Join-Path $repo 'crates\fan-daemon\modules\LGPL-2.1.txt'))
$null = $notices.AppendLine("$([Environment]::NewLine)$rule$([Environment]::NewLine)PawnIO modules LpcIO and AMDFamily17$([Environment]::NewLine)")
$null = $notices.AppendLine($lesser)
[IO.File]::WriteAllText((Join-Path $stage 'THIRD-PARTY.txt'), $notices.ToString())

if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
Compress-Archive -LiteralPath $stage -DestinationPath $zip

# The installer carries the folder that has just been packed.
$env:FAN_SETUP_PAYLOAD = $stage
try {
    & $cargo build --release --locked --manifest-path $manifest --target-dir $target -p fan-setup
    if ($LASTEXITCODE -ne 0) { throw 'The build of the installer failed.' }
} finally {
    Remove-Item Env:FAN_SETUP_PAYLOAD
}
Assert-Clean (Join-Path $target 'release\fan-setup.exe')
Copy-Item -LiteralPath (Join-Path $target 'release\fan-setup.exe') -Destination $setup -Force

$commit = & git -C $repo rev-parse --short HEAD
if (& git -C $repo status --porcelain) { $commit += ' WITH UNCOMMITTED CHANGES' }
foreach ($file in $setup, $zip) {
    Write-Output "$file"
    Write-Output "$([math]::Round((Get-Item -LiteralPath $file).Length / 1MB, 2)) MB, built from $commit"
    Write-Output "SHA-256 $((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLower())"
}
