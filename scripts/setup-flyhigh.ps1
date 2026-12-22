$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$runtime = Join-Path $root 'runtime'
$destination = Join-Path $runtime 'flyhigh'
$version = '0.26.0'
$marker = Join-Path $destination 'flyhighscaling-version.txt'
if ((Test-Path -LiteralPath $marker) -and (Get-Content -LiteralPath $marker -Raw).Trim() -eq $version) {
    Write-Output "FlyHigh $version is already installed in $destination"
    return
}

$release = "flyhigh-v$version-windows-x86_64"
$archive = "$release.zip"
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("flyhighscaling-setup-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $work | Out-Null
try {
    $download = Join-Path $work $archive
    Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/getflyhigh/flyhigh-engine/releases/download/v$version/$archive" -OutFile $download
    $expected = '29AED0D93D928F75CCE78EDF98135892A1E291E224E3DCCC47291F12F2442B05'
    if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $expected) {
        throw 'FlyHigh release archive SHA-256 does not match the pinned build.'
    }
    Expand-Archive -LiteralPath $download -DestinationPath $work
    New-Item -ItemType Directory -Path $runtime -Force | Out-Null
    if (Test-Path -LiteralPath $destination) {
        throw "The runtime directory holds another FlyHigh release. Move it aside before installing: $destination"
    }
    Move-Item -LiteralPath (Join-Path $work $release) -Destination $destination
    Set-Content -LiteralPath $marker -Value $version -Encoding ascii
    Write-Output "FlyHigh v$version installed in $destination"
} finally {
    $resolved = (Resolve-Path -LiteralPath $work).Path
    if ($resolved -eq $work -and (Split-Path -Leaf $resolved) -like 'flyhighscaling-setup-*') {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}