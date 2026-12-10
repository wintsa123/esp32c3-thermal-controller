param(
    [string]$Port = 'COM11',
    [int]$WaitSeconds = 900,
    [int]$PortWaitSeconds = 180,
    [int]$Baud = 115200,
    [string]$Bootloader = '',
    [string]$Partitions = '',
    [string]$App = ''
)

# 分段烧录：等芯片进入下载模式后，按 引导(0x0) / 分区表(0x8000) / 应用(0x20000) 三段分别写入。
#
# 为什么要分段：ST-Link 的虚拟串口在一次性写 4 MB 时容易在中途断连
# （`Communication error while flashing device`）。三段合计约 933 KB，明显更稳；
# 每段失败还会自动退回 esptool 重试一次。
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File "C:\Users\77077\Desktop\温控\scripts\flash-staged.ps1"
#   自定义： -Bootloader <bin> -Partitions <bin> -App <bin>
#
# 操作：关掉占用串口的程序 → 跑脚本 → 断电 → J5.4(BOOT) 接 GND → 上电（保持接地）

$ErrorActionPreference = 'Continue'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$flashDir = Join-Path $here '..\firmware\flash'

function Newest([string]$pattern, [string]$label) {
    $item = Get-ChildItem (Join-Path $flashDir $pattern) -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $item) { Write-Host "在 $flashDir 下找不到 $label（$pattern）" -ForegroundColor Red; exit 1 }
    return $item.FullName
}

if ([string]::IsNullOrWhiteSpace($Bootloader)) { $Bootloader = Newest '*-bootloader.bin' '引导镜像' }
if ([string]::IsNullOrWhiteSpace($Partitions)) { $Partitions = Newest '*-partitions.bin' '分区表' }
if ([string]::IsNullOrWhiteSpace($App)) { $App = Newest 'thermal-controller-*-ota.bin' '应用镜像' }

foreach ($f in @($Bootloader, $Partitions, $App)) {
    if (-not (Test-Path $f)) { Write-Host "找不到文件：$f" -ForegroundColor Red; exit 1 }
}

$log = Join-Path $env:TEMP 'flash-staged.log'
function Log([string]$text) {
    $line = "[{0:HH:mm:ss}] {1}" -f (Get-Date), $text
    Write-Host $line
    Add-Content -Path $log -Value $line
}

Set-Content -Path $log -Value '=== flash-staged 开始 ==='
Log ("引导   : {0}" -f (Resolve-Path $Bootloader).Path)
Log ("分区表 : {0}" -f (Resolve-Path $Partitions).Path)
Log ("应用   : {0}" -f (Resolve-Path $App).Path)

# ---- 1) 等 ROM 横幅 ----
$sp = New-Object System.IO.Ports.SerialPort $Port, 115200, 'None', 8, 'One'
$sp.ReadTimeout = 500
$portWatch = [Diagnostics.Stopwatch]::StartNew()
$opened = $false
while ($portWatch.Elapsed.TotalSeconds -lt $PortWaitSeconds) {
    try { $sp.Open(); $opened = $true; break } catch { Start-Sleep -Seconds 2 }
}
if (-not $opened) {
    Log "等待 $PortWaitSeconds 秒仍打不开 $Port：请关闭占用串口的程序（浏览器 Web Serial 烧录页面、串口助手等）。"
    exit 2
}
Log "$Port 已打开，等待 ESP-ROM 横幅（请断电 → BOOT 接 GND → 上电）…"

$seen = New-Object System.Text.StringBuilder
$watch = [Diagnostics.Stopwatch]::StartNew()
$buffer = New-Object byte[] 4096
$found = $false
while ($watch.Elapsed.TotalSeconds -lt $WaitSeconds) {
    try {
        $n = $sp.Read($buffer, 0, $buffer.Length)
        if ($n -gt 0) {
            [void]$seen.Append([Text.Encoding]::ASCII.GetString($buffer, 0, $n))
            if ($seen.ToString() -match 'ESP-ROM') { $found = $true; break }
        }
    } catch [TimeoutException] {
    } catch { Start-Sleep -Milliseconds 20 }
}
$sp.Close()
if (-not $found) { Log "等待 $WaitSeconds 秒没看到 ESP-ROM 横幅，已中止。"; exit 3 }
Log '看到 ESP-ROM，芯片已在下载模式。'

# ---- 2) 三段写入 ----
function Write-Part([string]$address, [string]$file, [string]$label) {
    Log ("写入 {0} → {1}" -f $label, $address)
    cmd /c "espflash write-bin $address --chip esp32c3 --port $Port --before no-reset --baud $Baud `"$file`" 2>&1" |
        ForEach-Object { Log ("    " + $_) }
    if ($LASTEXITCODE -eq 0) { Log ("{0} 写入成功。" -f $label); return $true }

    Log ("{0} espflash 失败（exit {1}），改用 esptool 重试。" -f $label, $LASTEXITCODE)
    Start-Sleep -Seconds 2
    cmd /c "esptool --chip esp32c3 --port $Port --baud $Baud --before no-reset write_flash $address `"$file`" 2>&1" |
        ForEach-Object { Log ("    " + $_) }
    if ($LASTEXITCODE -eq 0) { Log ("{0} 写入成功（esptool）。" -f $label); return $true }

    Log ("{0} 两工具都失败。" -f $label) -ErrorAction SilentlyContinue
    return $false
}

if (-not (Write-Part '0x0' (Resolve-Path $Bootloader).Path '引导')) { exit 4 }
if (-not (Write-Part '0x8000' (Resolve-Path $Partitions).Path '分区表')) { exit 5 }
if (-not (Write-Part '0x20000' (Resolve-Path $App).Path '应用')) { exit 6 }

Log '三段全部写入完成：请松开 J5.4(BOOT) 的接地，再重新上电。'
exit 0
