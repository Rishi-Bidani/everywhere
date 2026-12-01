# Builds the release exe and wraps it in target\installer\EverywhereSetup-<version>.exe.
# Needs Inno Setup 6: winget install JRSoftware.InnoSetup --scope user
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot

cargo build --release --manifest-path "$root\Cargo.toml"
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
# build.rs draws the icon; the newest one is from this build.
$icon = Get-ChildItem "$root\target\release\build\everywhere-*\out\everywhere.ico" |
    Sort-Object LastWriteTime | Select-Object -Last 1

$iscc = @(
    (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 is not installed: winget install JRSoftware.InnoSetup --scope user' }

& $iscc /Q "/DAppVersion=$version" "/DIcon=$($icon.FullName)" "$PSScriptRoot\everywhere.iss"
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Get-Item "$root\target\installer\EverywhereSetup-$version.exe"
