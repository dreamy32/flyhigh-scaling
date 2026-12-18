param([switch] $Stop)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$project = Split-Path -Parent $PSScriptRoot
$target = Join-Path $project 'target'
$runDirectory = Join-Path $target 'dev-run'
$stopFile = Join-Path $runDirectory 'stop'
New-Item -ItemType Directory -Force -Path $runDirectory | Out-Null

if ($Stop) {
    New-Item -ItemType File -Force -Path $stopFile | Out-Null
    return
}

$lockFile = Join-Path $runDirectory 'watcher.lock'
try {
    $watchLock = [IO.File]::Open($lockFile, 'OpenOrCreate', 'ReadWrite', 'None')
} catch [IO.IOException] {
    throw 'The FlyHighScaling dev watcher is already running.'
}

function Get-SourceStamp {
    $files = @(
        Get-Item -LiteralPath (Join-Path $project 'Cargo.toml'), (Join-Path $project 'Cargo.lock') -ErrorAction SilentlyContinue
        Get-ChildItem -LiteralPath (Join-Path $project 'src') -Recurse -File
    )
    ($files | Sort-Object FullName | ForEach-Object {
        "$($_.FullName)|$($_.Length)|$($_.LastWriteTimeUtc.Ticks)"
    }) -join "`n"
}

function Start-DevWindow {
    $exe = Join-Path $runDirectory 'flyhighscaling.exe'
    $instances = Get-Process -Name flyhighscaling -ErrorAction SilentlyContinue
    foreach ($instance in $instances) {
        if ($instance.Path -ne $exe) {
            Write-Host "Closing the FlyHighScaling started from $($instance.Path)."
        }
        if ($instance.CloseMainWindow() -and $instance.WaitForExit(3000)) { continue }
        if (-not $instance.HasExited) { Stop-Process -InputObject $instance }
        if (-not $instance.WaitForExit(3000)) { throw 'The previous dev window did not close.' }
    }

    Copy-Item -LiteralPath (Join-Path $target 'debug\flyhighscaling.exe') -Destination $exe -Force
    $app = Start-Process -FilePath $exe -WorkingDirectory $project -WindowStyle Normal -PassThru
    Write-Host "FlyHighScaling dev started (PID $($app.Id))."
}

Push-Location -LiteralPath $project
try {
    if (Test-Path -LiteralPath $stopFile) { Remove-Item -LiteralPath $stopFile }
    Write-Host 'Watching src, Cargo.toml, and Cargo.lock.'
    $lastObserved = $null
    $lastBuild = $null
    while (-not (Test-Path -LiteralPath $stopFile)) {
        $stamp = Get-SourceStamp
        if ($stamp -ceq $lastObserved -and $stamp -cne $lastBuild) {
            $lastBuild = $stamp
            & cargo build --locked --target-dir $target
            if ($LASTEXITCODE -eq 0 -and -not (Test-Path -LiteralPath $stopFile)) {
                Start-DevWindow
            }
        }
        $lastObserved = $stamp
        Start-Sleep -Milliseconds 400
    }
} finally {
    Pop-Location
    $watchLock.Dispose()
}
