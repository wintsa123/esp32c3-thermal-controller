param(
    [string]$Port = 'COM11',
    [string]$MergedImage = 'C:\Users\77077\Desktop\温控\firmware\flash\all-wireless-merged.bin',
    [int]$WaitSeconds = 900,
    [int]$Baud = 460800
)

# 在窗口内持续监听，一旦看到 ROM 启动横幅（ESP-ROM）就自动烧录。
#
# 关键点：串口悬空时会持续产生噪声字节，所以**不能**因为"收到数据"就提前结束，
# 必须一直听到窗口结束或听到 ESP-ROM。正常/下载模式上电都会打印启动横幅。
#
# 用法：powershell -File scripts\auto-flash-on-boot.ps1 -Port COM11
# 然后断电 → J5.4(BOOT) 接 GND → 上电。

# 注意：不能用 Stop —— espflash 的进度输出走 stderr，PowerShell 5.1 会把它当错误记录，
# 加上 Stop 会直接终止脚本。这里改成 Continue 并用 $LASTEXITCODE 判定。
$ErrorActionPreference = 'Continue'

$log = Join-Path $env:TEMP 'auto-flash.log'
function Log([string]$text) {
    $line = "[{0:HH:mm:ss}] {1}" -f (Get-Date), $text
    Write-Host $line
    Add-Content -Path $log -Value $line
}

if (-not (Test-Path $MergedImage)) { throw "合并镜像不存在：$MergedImage" }
Set-Content -Path $log -Value "=== 等待 $Port 上的 ROM 启动横幅（最多 $WaitSeconds 秒）==="

$sp = New-Object System.IO.Ports.SerialPort $Port, 115200, 'None', 8, 'One'
$sp.ReadTimeout = 500
try {
    $sp.Open()
} catch {
    Log "打不开 $Port：$($_.Exception.Message)"
    Log '先把占用串口的程序关掉（浏览器里用 Web Serial 的烧录页面也会独占端口）。'
    exit 2
}

$seen = New-Object System.Text.StringBuilder
$raw = New-Object System.IO.MemoryStream
$watch = [Diagnostics.Stopwatch]::StartNew()
$buffer = New-Object byte[] 4096
$noise = 0
$found = $false

while ($watch.Elapsed.TotalSeconds -lt $WaitSeconds) {
    try {
        $n = $sp.Read($buffer, 0, $buffer.Length)
        if ($n -gt 0) {
            # 注意：PowerShell 5.1（.NET Framework）没有 Encoding.Latin1，这里用 ASCII 做横幅匹配。
            [void]$seen.Append([Text.Encoding]::ASCII.GetString($buffer, 0, $n))
            $raw.Write($buffer, 0, $n)
            if ($seen.ToString() -match 'ESP-ROM') { $found = $true; break }
            $noise += $n
        }
    } catch [TimeoutException] {
    } catch {
        Start-Sleep -Milliseconds 20
    }
}
$sp.Close()

$text = $seen.ToString()
$all = $raw.ToArray()
$raw.Dispose()
if ($all.Length -gt 0) {
    [IO.File]::WriteAllBytes((Join-Path $env:TEMP 'auto-flash-capture.bin'), $all)
}

if (-not $found) {
    Log ("等待 {0} 秒没有收到 'ESP-ROM' 启动横幅（期间收到 {1} 字节噪声/数据）。" -f $WaitSeconds, $noise)
    Log '说明 ESP 的 TX 没有真正接到适配器的 RX，或板子没有上电。请检查后重试：'
    Log '  1) 适配器 RX ← J5 左起第 3 孔（ESP_TX）；接反或接触不良只会收到噪声；'
    Log '  2) 适配器 TX → J5 左起第 2 孔（ESP_RX）；'
    Log '  3) 适配器 GND ↔ J5 最右孔（共地）；'
    Log '  4) J1 有 12 V；监听期间**断电再上电**（BOOT 接 GND 进下载模式）。'
    exit 3
}

Log '收到 ROM 启动横幅：'
foreach ($line in ($text -split "`n" | Select-Object -First 6)) { Log ("    " + $line.TrimEnd()) }

Log '开始擦除整片 flash…'
cmd /c "espflash erase-flash --chip esp32c3 --port $Port --before no-reset --baud 115200 2>&1" | ForEach-Object { Log $_ }
if ($LASTEXITCODE -ne 0) { Log "擦除失败（exit $LASTEXITCODE）。"; exit 4 }

Log "写入合并镜像到 0x0：$MergedImage"
cmd /c "espflash write-bin 0x0 --chip esp32c3 --port $Port --before no-reset --baud $Baud `"$MergedImage`" 2>&1" | ForEach-Object { Log $_ }
if ($LASTEXITCODE -ne 0) { Log "烧录失败（exit $LASTEXITCODE）。"; exit 5 }

Log '烧录完成：请松开 J5.4(BOOT) 的接地，再重新上电。'
exit 0
