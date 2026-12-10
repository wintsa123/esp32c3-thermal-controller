param(
    [string]$Port = 'COM11',
    [int]$WaitSeconds = 900,
    [int]$Baud = 460800
)

# 一键烧录 1.1.0：等芯片进入下载模式（打印 ESP-ROM 横幅）后，自动擦除并写入合并镜像。
#
# 用法（在 PowerShell 里）：
#   powershell -ExecutionPolicy Bypass -File "C:\Users\77077\Desktop\温控\scripts\flash-1.1.0.ps1"
#
# 操作步骤：
#   1. 关掉占用串口的程序（浏览器里用 Web Serial 的烧录页面、串口助手等）；
#   2. 脚本开始后：断开 J1 → 把 J5 左起第 1 针（J5.4，BOOT）接到 GND → 重新上电，保持接地；
#   3. 看到 "ESP-ROM" 字样后会自动擦除 + 写入，约 2 分钟；
#   4. 完成后松开 BOOT 接地，重新上电。

$ErrorActionPreference = 'Continue'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$image = Join-Path $here '..\firmware\flash\all-wireless-1.1.0-merged.bin'

if (-not (Test-Path $image)) {
    Write-Host "找不到镜像：$image" -ForegroundColor Red
    Write-Host '先在 firmware 目录执行：espflash save-image --merge --chip esp32c3 --partition-table partitions.csv <ELF> flash\all-wireless-1.1.0-merged.bin'
    exit 1
}

# 顺带校验一次镜像：app_desc 在 0x20000 + 0x20，magic 0xABCD5432，版本串紧随其后。
$bytes = [IO.File]::ReadAllBytes((Resolve-Path $image).Path)
$magic = [BitConverter]::ToUInt32($bytes, 0x20020)
# 版本字段是 32 字节定长，NUL 之后可能还有填充字节，因此以第一个 NUL 截断。
$version = ([Text.Encoding]::ASCII.GetString($bytes, 0x20030, 32) -split "`0")[0]
Write-Host ("镜像: {0}" -f (Resolve-Path $image).Path)
Write-Host ("大小: {0} 字节" -f $bytes.Length)
Write-Host ("0x20000 应用: magic=0x{0:X8}, 版本='{1}'" -f $magic, $version)
# 注意：0xABCD5432 超出 Int32 范围，PowerShell 会把它解析成负数 Int32，
# 与 ToUInt32 的返回值比较永远不相等，所以这里用十六进制字符串比对。
if (('0x{0:X8}' -f $magic) -ne '0xABCD5432' -or $version -ne '1.1.0') {
    Write-Host '镜像内应用描述不符合预期（应为 1.1.0），已中止。' -ForegroundColor Red
    exit 1
}

$imagePath = (Resolve-Path $image).Path
& (Join-Path $here 'auto-flash-on-boot.ps1') -Port $Port -MergedImage $imagePath -WaitSeconds $WaitSeconds -Baud $Baud
exit $LASTEXITCODE
