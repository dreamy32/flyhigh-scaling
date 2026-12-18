$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
& (Join-Path $PSScriptRoot 'setup-flyhigh.ps1')
$engine = Join-Path $root 'runtime\flyhigh'

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$runtime = & $vswhere -products * -latest -find 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\vcruntime140.dll' | Select-Object -Last 1
if (-not $runtime) { throw 'No Visual C++ runtime to ship: install the MSVC build tools' }

$target = Join-Path $root 'target\package'
$flags = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location -LiteralPath $root
try {
    $env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~"
    cargo build --release --locked --target-dir $target
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags
    Pop-Location
}

$dist = Join-Path $root 'dist'
$stage = Join-Path $dist 'FlyHighScaling'
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $stage 'flyhigh\lib'), (Join-Path $stage 'flyhigh\models\flyhighfg2'), (Join-Path $stage 'flyhigh\models\flyhighfg2s') | Out-Null
Copy-Item -LiteralPath $runtime -Destination $stage
Copy-Item -LiteralPath (Join-Path $target 'release\flyhighscaling.exe') -Destination (Join-Path $stage 'FlyHighScaling.exe')
$files = @(
    'lib\flyhigh.dll', 'lib\dxcompiler.dll', 'lib\dxil.dll',
    'models\graph.json', 'models\flyhighfg.json', 'models\flyhighfg.bin',
    'models\flyhighfg2\graph.json', 'models\flyhighfg2\flyhighfg.json', 'models\flyhighfg2\flyhighfg.bin',
    'models\flyhighfg2s\graph.json', 'models\flyhighfg2s\flyhighfg.json', 'models\flyhighfg2s\flyhighfg.bin',
    'models\WEIGHTS_LICENSE.md',
    'LICENSE', 'NOTICE', 'LICENSE-dxcompiler.txt', 'LICENSE-dxil.txt'
)
foreach ($file in $files) {
    Copy-Item -LiteralPath (Join-Path $engine $file) -Destination (Join-Path $stage "flyhigh\$file")
}

$zip = Join-Path $dist 'FlyHighScaling.zip'
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
Write-Output "Packaged $zip"
