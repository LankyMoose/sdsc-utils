# Stage a portable SDSC Utils folder: sdsc-utils.exe only.
#
# Usage:
#   ./packaging/stage-portable.ps1 -ExePath target/release/sdsc-utils.exe `
#       -OutDir target/portable
#
# The Browser engine (CEF) is not bundled next to the exe. Install it from
# Home -> Apps -> Browser; it lands in %APPDATA%\sdsc-utils\cef-engine-<stamp>.
# Existing sidecar installs from older portable bundles still resolve as a
# legacy fallback, but new packages should not create one.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string] $ExePath,

    [Parameter(Mandatory = $false)]
    [string] $OutDir = "target/portable"
)

$ErrorActionPreference = "Stop"

$exe = Resolve-Path $ExePath
$out = Join-Path (Get-Location) $OutDir
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Path $out -Force | Out-Null

Copy-Item $exe (Join-Path $out "sdsc-utils.exe") -Force

Write-Host "Wrote $out (exe only)"
Write-Host "Install the Browser engine from Home -> Apps -> Browser (stores it under %APPDATA%\sdsc-utils)."
