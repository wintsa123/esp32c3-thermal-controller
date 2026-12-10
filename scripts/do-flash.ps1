param(
    [string]$Port = 'COM11',
    [string]$MergedImage = 'C:\Users\77077\Desktop\温控\firmware\flash\all-wireless-merged.bin',
    [int]$WaitPortSeconds = 180,
    [int]$Baud = 460800
)

# 等端口空出来后直接烧录（不做 ROM 探测，适用于已经手动进入下载模式的板子）。
# 用法：powershell -File scripts\do-flash.ps1 -Port COM11

$ErrorActionPreference = 'Continue'

function Log([string]$text) {
    Write-Host ("[{0:HH:mm:ss}] {1}" -f (Get-Date), $text)
}

if (-not (Test-Path $MergedImage)) { throw "合并镜像不存在：$MergedImage" }

# 1) 等端口空出来（浏览器 Web Serial 页面会独占端口）
$free = $false
$watch = [Diagnostics.Stopwatch]::StartNew()
while ($watch.Elapsed.TotalSeconds -lt $WaitPortSeconds) {
    try {
        $probe = New-Object System.IO.Ports.SerialPort $Port, 115200, 'None', 8, 'One'
        $probe.Open()
        $probe.Close()
        $free = $true
        break
    } catch {
        Start-Sleep -Seconds 2
    }
}

if (-not $free) {
    Log "等待 $WaitPortSeconds 秒后 $Port 仍被占用。请关闭占用串口的程序（浏览器里用 Web Serial 的烧录页面、串口助手等）后重试。"
    exit 2
}
Log "$Port 已可用，开始烧录。"

# 2) 擦除整片
Log '擦除整片 flash…'
cmd /c "espflash erase-flash --chip esp32c3 --port $Port --before no-reset --baud $Baud 2>&1" | ForEach-Object { Log $_ }
if ($LASTEXITCODE -ne 0) { Log "擦除失败（exit $LASTEXITCODE）。"; exit 3 }

# 3) 把合并镜像写到 0x0（含 bootloader + 分区表 + 应用）
Log "写入 $MergedImage 到 0x0…"
cmd /c "espflash write-bin 0x0 --chip esp32c3 --port $Port --before no-reset --baud $Baud `"$MergedImage`" 2>&1" | ForEach-Object { Log $_ }
if ($LASTEXITCODE -ne 0) { Log "写入失败（exit $LASTEXITCODE）。"; exit 4 }

Log '烧录完成：请松开 J5.4(BOOT) 的接地，再重新上电；正常应看到 "ota: 无有效 otadata 条目（首次上电属正常）"。'
exit 0
