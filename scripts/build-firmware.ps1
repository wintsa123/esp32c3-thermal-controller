param(
    [switch]$Image,
    [string]$OutFile = 'thermal-controller.bin'
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$firmware = Join-Path $root 'firmware'
$target = 'riscv32imc-unknown-none-elf'

# .cargo/config.toml 把 target 目录设为 ../../../thermal-fw-target，相对基准是含 .cargo 的
# 目录（firmware/），即上溯三级：firmware -> 项目根 -> 项目父目录 -> 祖父目录（纯 ASCII）。
$targetRoot = [System.IO.Path]::GetFullPath((Join-Path $firmware '..\..\..\thermal-fw-target'))
$elf = Join-Path $targetRoot "$target\release\thermal-controller"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo (Rust) is required to build the firmware.'
}

Push-Location $firmware
try {
    Write-Host "Building Rust firmware for ESP32-C3 ($target)..."
    & cargo build -p thermal-controller --release --target $target
    if ($LASTEXITCODE -ne 0) { throw 'Firmware build failed.' }
} finally {
    Pop-Location
}

if (-not (Test-Path $elf)) { throw "Expected ELF was not produced: $elf" }
Write-Host ("ELF: {0} ({1} bytes)" -f $elf, (Get-Item $elf).Length)

if ($Image) {
    $espflash = Get-Command espflash -ErrorAction SilentlyContinue
    if (-not $espflash) { throw 'espflash is required to produce a flashable image.' }

    $partitionTable = Join-Path $firmware 'partitions.csv'
    $outPath = Join-Path $firmware $OutFile
    Write-Host "Producing flashable image: $outPath"
    & $espflash.Source save-image --chip esp32c3 --partition-table $partitionTable $elf $outPath
    if ($LASTEXITCODE -ne 0) { throw 'espflash save-image failed.' }
    Write-Host ("Image: {0} ({1} bytes)" -f $outPath, (Get-Item $outPath).Length)
}
