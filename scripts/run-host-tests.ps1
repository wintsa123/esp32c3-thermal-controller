$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$firmware = Join-Path $root 'firmware'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo (Rust) is required to run host tests.'
}

Write-Host 'Running host tests for the Rust firmware logic (thermal-core)...'
Push-Location $firmware
try {
    & cargo test -p thermal-core
    if ($LASTEXITCODE -ne 0) { throw 'thermal-core host tests failed.' }
} finally {
    Pop-Location
}

Write-Output 'Host tests passed.'
