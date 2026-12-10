param(
    [string]$Port = 'COM11',
    [int]$Baud = 115200,
    [int]$Seconds = 20
)

# 只读监听一个串口，把收到的字节以 ASCII 形式打印出来。
# 用途：验证 ESP32-C3 的 TX 是否真的接到了转串口，以及板子是否进入了 ROM 下载模式
# （进入下载模式后上电，115200 下一定会打印 "ESP-ROM:esp32c3..."）。
#
# 用法：powershell -File scripts\listen-serial.ps1 -Port COM11 -Seconds 20
# 然后在监听期间给板上电（手动烧录时 J5.4/BOOT 需接 GND）。

$ErrorActionPreference = 'Stop'

$sp = New-Object System.IO.Ports.SerialPort $Port, $Baud, 'None', 8, 'One'
$sp.ReadTimeout = 500

Write-Host "监听 $Port @ $Baud，持续 $Seconds 秒（现在请给板上电/复位）..."
$sp.Open()
$watch = [Diagnostics.Stopwatch]::StartNew()
$buffer = New-Object byte[] 4096
$total = 0

try {
    while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
        try {
            $read = $sp.Read($buffer, 0, $buffer.Length)
            if ($read -gt 0) {
                $total += $read
                # 固件日志是 UTF-8（含中文），按 UTF-8 解码后再显示
                $text = [Text.Encoding]::UTF8.GetString($buffer, 0, $read)
                Write-Host ("[{0,6:N2}s] {1} 字节: {2}" -f $watch.Elapsed.TotalSeconds, $read, $text)
            }
        } catch [TimeoutException] {
        }
    }
} finally {
    $sp.Close()
}

if ($total -eq 0) {
    Write-Host '没有收到任何字节。可能原因：' -ForegroundColor Yellow
    Write-Host '  1) 板子没有供电（J1 需要 12 V；不要用转串口的 VCC 供电）；'
    Write-Host '  2) 转串口 RX 没有接到 J5.2（ESP_TX），或 TX/RX 接反；'
    Write-Host '  3) 没有共地（转串口 GND 必须接 J5.1）；'
    Write-Host '  4) 端口选错（设备管理器里确认 ST-Link 虚拟串口的端口号）。'
} else {
    Write-Host "共收到 $total 字节。" -ForegroundColor Green
}
