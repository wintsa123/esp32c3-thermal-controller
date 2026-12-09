param(
    [string]$Port
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($Port)) {
    $stLinkPorts = @(
        Get-CimInstance Win32_SerialPort |
            Where-Object { $_.Name -match 'ST.?Link.*\(COM\d+\)' }
    )

    if ($stLinkPorts.Count -eq 0) {
        Write-Error 'No ST-Link virtual COM port was found. Connect the ST-Link or pass -Port COMx.'
        exit 2
    }

    if ($stLinkPorts.Count -gt 1) {
        $stLinkPorts | Select-Object DeviceID, Name | Format-Table -AutoSize
        Write-Error 'More than one ST-Link COM port was found. Pass the desired one with -Port.'
        exit 2
    }

    $Port = $stLinkPorts[0].DeviceID
}

$esptool = Get-Command esptool -ErrorAction SilentlyContinue
if ($null -eq $esptool) {
    Write-Error 'esptool was not found in PATH. Activate the ESP-IDF environment or install esptool first.'
    exit 2
}

Write-Host "Checking ESP32-C3 on $Port (read-only chip identification)..."
& $esptool.Source --chip esp32c3 --port $Port --before no-reset --baud 115200 --connect-attempts 5 chip-id
$exitCode = $LASTEXITCODE

if ($exitCode -eq 0) {
    Write-Host 'ESP32-C3 responded successfully.' -ForegroundColor Green
} else {
    Write-Host 'Chip identification failed. Check that GPIO9/BOOT is low during reset or power-up, and check the UART signal.' -ForegroundColor Yellow
}

exit $exitCode
