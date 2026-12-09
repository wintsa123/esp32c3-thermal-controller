param(
    [string]$Port = 'COM11',
    [int]$Baud = 115200
)

# ST-Link 虚拟串口 / USB-TTL 的自环测试。
# 用法：把适配器的 TX 与 RX 两根信号线**直接短接**（最好先从板上拔下来），然后运行：
#   pwsh -File scripts/serial-loopback.ps1 -Port COM11
# 能看到 "回环成功" 说明适配器、驱动与端口映射都正常，问题在板子侧（供电/接线/BOOT）。
# 若失败，说明端口选错、适配器 VCP 未工作，或这两根线没接到适配器的 TX/RX 引脚上。

$ErrorActionPreference = 'Stop'

$sp = New-Object System.IO.Ports.SerialPort $Port, $Baud, 'None', 8, 'One'
$sp.ReadTimeout = 1000
$sp.WriteTimeout = 1000

$pattern = [Text.Encoding]::ASCII.GetBytes("LOOPBACK-TEST-1234567890\r\n")

$sp.Open()
try {
    $sp.DiscardInBuffer()
    Start-Sleep -Milliseconds 100
    $sp.Write($pattern, 0, $pattern.Length)
    Start-Sleep -Milliseconds 300

    $buffer = New-Object byte[] 256
    $received = @()
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt 1500) {
        try {
            $n = $sp.Read($buffer, 0, $buffer.Length)
            if ($n -gt 0) { $received += $buffer[0..($n - 1)] }
        } catch [TimeoutException] {
        }
    }
} finally {
    $sp.Close()
}

if ($received.Count -ge $pattern.Length) {
    Write-Host ("回环成功：收到 {0} 字节: {1}" -f $received.Count, [Text.Encoding]::ASCII.GetString([byte[]]$received)) -ForegroundColor Green
    exit 0
}

Write-Host ("回环失败：发出 {0} 字节，只收到 {1} 字节。" -f $pattern.Length, $received.Count) -ForegroundColor Yellow
Write-Host '请依次确认：'
Write-Host "  1) 端口号是否正确（设备管理器 → 端口，拔插 USB 看哪个端口出现/消失）；"
Write-Host '  2) 短接的是适配器自己的 TX 与 RX 两根信号线（不是 SWCLK/SWDIO）；'
Write-Host '  3) 若用 ST-Link：确认这两根是 VCP_TX/VCP_RX（20 针排线的 13/14，或 10 针上的 RXD/TXD）。'
exit 1
