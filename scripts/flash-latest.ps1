param(
    [string]$Port = 'COM11',
    [int]$WaitSeconds = 900,
    [int]$Baud = 460800,
    [string]$Image = ''
)

# 通用烧录脚本：自动选择 firmware\flash 下**最新的** all-wireless-*-merged.bin，
# 校验其应用描述（magic + 版本），等芯片进入下载模式后自动擦除并写入。
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File "C:\Users\77077\Desktop\温控\scripts\flash-latest.ps1"
#   指定文件：    ... -Image "C:\Users\77077\Desktop\温控\firmware\flash\all-wireless-1.1.1-merged.bin"
#
# 操作：关掉占用串口的程序 → 跑脚本 → 断开 J1 → J5.4(BOOT) 接 GND → 上电（保持接地）
#       → 看到 ESP-ROM 后自动烧录 → 完成后松开 BOOT 重新上电。

$ErrorActionPreference = 'Continue'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$flashDir = Join-Path $here '..\firmware\flash'

if ([string]::IsNullOrWhiteSpace($Image)) {
    $candidate = Get-ChildItem (Join-Path $flashDir 'all-wireless-*-merged.bin') -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if (-not $candidate) {
        Write-Host "在 $flashDir 下找不到 all-wireless-*-merged.bin" -ForegroundColor Red
        exit 1
    }
    $Image = $candidate.FullName
}

if (-not (Test-Path $Image)) { Write-Host "找不到镜像：$Image" -ForegroundColor Red; exit 1 }

$bytes = [IO.File]::ReadAllBytes((Resolve-Path $Image).Path)
$magic = [BitConverter]::ToUInt32($bytes, 0x20020)
# 版本字段 32 字节定长，NUL 之后可能有填充字节，按第一个 NUL 截断。
$version = ([Text.Encoding]::ASCII.GetString($bytes, 0x20030, 32) -split "`0")[0]

Write-Host ("镜像: {0}" -f (Resolve-Path $Image).Path)
Write-Host ("大小: {0} 字节" -f $bytes.Length)
Write-Host ("0x20000 应用: magic=0x{0:X8}, 版本='{1}'" -f $magic, $version)
Write-Host ("SHA-256: {0}" -f (Get-FileHash (Resolve-Path $Image).Path -Algorithm SHA256).Hash)

# 注意：0xABCD5432 超出 Int32 范围，PowerShell 会把它解析成负数 Int32，
# 与 ToUInt32 的返回值比较永远不相等，所以用十六进制字符串比对。
if (('0x{0:X8}' -f $magic) -ne '0xABCD5432') {
    Write-Host '镜像里没有有效的应用描述（magic 不符），已中止。' -ForegroundColor Red
    exit 1
}

& (Join-Path $here 'auto-flash-on-boot.ps1') -Port $Port -MergedImage (Resolve-Path $Image).Path -WaitSeconds $WaitSeconds -Baud $Baud
exit $LASTEXITCODE
