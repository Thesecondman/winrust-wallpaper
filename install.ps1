param(
    [switch]$Uninstall,
    [ValidateRange(15,86400)][int]$IntervalSeconds = 3600
)
$ErrorActionPreference = 'Stop'
$mods = Join-Path $env:APPDATA 'WinRust\mods'
$mod = Join-Path $mods 'bing-rotation.txt'
$config = Join-Path $mods 'settings\bing-rotation.ini'
$folder = Join-Path $env:LOCALAPPDATA 'WinRust\bing-rotation'
$exe = Join-Path $folder 'BingRotation.exe'
$build = Join-Path $folder 'BingRotation.build.exe'
$previous = Join-Path $folder 'BingRotation.previous.exe'
$pins = Join-Path $env:APPDATA 'topbar-tray.txt'
$addedPin = Join-Path $folder 'added-tray-pin'

function Stop-BingRotation {
    $workers = @(Get-Process -Name BingRotation -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
    if ($workers.Count) {
        $stop = Start-Process -FilePath $exe -ArgumentList '--stop' -WindowStyle Hidden -Wait -PassThru
        if ($stop.ExitCode -ne 0) { throw 'Unable to stop BingRotation.' }
        foreach ($worker in $workers) {
            if (!$worker.WaitForExit(45000)) { throw 'BingRotation is still busy. Retry after the download finishes.' }
        }
    }
}

if ($Uninstall) {
    Stop-BingRotation
    if (Test-Path -LiteralPath $exe) {
        $restore = Start-Process -FilePath $exe -ArgumentList '--restore' -WindowStyle Hidden -Wait -PassThru
        if ($restore.ExitCode -ne 0) { throw "Restore failed. Files retained. See $folder\rotation.log" }
    }
    if ((Test-Path -LiteralPath $addedPin) -and (Test-Path -LiteralPath $pins)) {
        $list = [IO.File]::ReadAllText($pins)
        $updated = $list -replace '(?im)^bingrotation\.exe\r?\n?', ''
        if ($updated -cne $list) { [IO.File]::WriteAllText($pins, $updated) }
    }
    foreach ($file in @($mod, $config, $exe, $build, $previous, $addedPin, "$folder\paused", "$folder\rotation.log", "$folder\original.txt", "$folder\pictures\latest.txt", "$folder\pictures\catalog.json", "$folder\pictures\catalog.tmp")) {
        if (Test-Path -LiteralPath $file -PathType Leaf) { Remove-Item -LiteralPath $file }
    }
    $pictures = Join-Path $folder 'pictures'
    if (Test-Path -LiteralPath $pictures) {
        Get-ChildItem -LiteralPath $pictures -File | Where-Object { $_.Name -match '^OHR\.[a-zA-Z0-9_-]+\.jpg(\.part)?$' } |
            ForEach-Object { Remove-Item -LiteralPath $_.FullName }
    }
    foreach ($dir in @($pictures, $folder)) {
        if ((Test-Path -LiteralPath $dir) -and !(Get-ChildItem -LiteralPath $dir -Force)) { [IO.Directory]::Delete($dir) }
    }
    return
}

if (!(Test-Path -LiteralPath "$env:ProgramFiles\rs-search\rs-launcher.exe")) { throw 'WinRust rs-launcher is required.' }
$binary = Join-Path $PSScriptRoot 'BingRotation.exe'
if (Test-Path -LiteralPath "$PSScriptRoot\Cargo.toml") {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot 'target' }
    & cargo.exe build --locked --release --manifest-path "$PSScriptRoot\Cargo.toml" --target-dir $target
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed. The installed mod has not been changed.' }
    $binary = Join-Path $target 'release\bing-rotation.exe'
}
if (!(Test-Path -LiteralPath $binary -PathType Leaf)) { throw 'Missing BingRotation.exe. Extract the entire build artifact.' }
$manifest = Join-Path $PSScriptRoot 'bing-rotation.txt'
if (!(Test-Path -LiteralPath $manifest -PathType Leaf)) { throw 'Missing bing-rotation.txt.' }
[IO.Directory]::CreateDirectory($folder) | Out-Null
[IO.File]::Copy($binary, $build, $true)
$updating = Test-Path -LiteralPath $exe

[IO.Directory]::CreateDirectory((Split-Path -Parent $config)) | Out-Null
if ($PSBoundParameters.ContainsKey('IntervalSeconds') -or !(Test-Path -LiteralPath $config)) {
    [IO.File]::WriteAllText($config, "interval_seconds=$IntervalSeconds")
}
[IO.File]::Copy($manifest, $mod, $true)
# WinRust reads the custom list on topbar startup. Leave the Windows defaults intact if there is no list.
if (Test-Path -LiteralPath $pins) {
    $list = [IO.File]::ReadAllText($pins)
    if ($list -notmatch '(?im)^bingrotation\.exe\r?$') {
        if ($list -and !$list.EndsWith([char]10)) { $list += [char]10 }
        [IO.File]::WriteAllText($pins, $list + 'bingrotation.exe')
        [IO.File]::WriteAllText($addedPin, '')
    }
}
$mode = if ($updating) { '--attach' } else { '--run' }
Stop-BingRotation
$replaced = $false
try {
    if ($updating) {
        [IO.File]::Replace($build, $exe, $previous)
        $replaced = $true
    } else { [IO.File]::Move($build, $exe) }
    $worker = Start-Process -FilePath $exe -ArgumentList $mode -WindowStyle Hidden -PassThru
    if ($worker.WaitForExit(2000)) { throw "BingRotation exited during startup. See $folder\rotation.log" }
} catch {
    if ($updating) {
        if ($replaced) { [IO.File]::Replace($previous, $exe, [NullString]::Value) }
        Start-Process -FilePath $exe -ArgumentList '--attach' -WindowStyle Hidden
    }
    throw
}
Write-Output "Installed $mod"
