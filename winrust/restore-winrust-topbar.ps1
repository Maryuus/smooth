#Requires -Version 5.1
<#
.SYNOPSIS
    Instantly restores WinRust's original topbar.exe Scheduled Task and switches back from Smooth.
#>
$ErrorActionPreference = 'Stop'

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)
if (-not $isAdmin) {
    Start-Process powershell.exe -Verb RunAs -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`"" -Wait
    exit 0
}

$backupXml = Join-Path $env:LOCALAPPDATA 'SmoothWinRust\topbar-task-backup.xml'

# Stop Smooth cleanly (lets it restore SPI_SETWORKAREA).
$smoothExe = Join-Path $env:LOCALAPPDATA 'SmoothWinRust\smooth.exe'
if (Test-Path $smoothExe) {
    & $smoothExe --quit 2>$null
    Start-Sleep -Milliseconds 500
}
Get-Process -Name 'smooth' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

# Remove IFEO redirect on topbar.exe so original topbar.exe can launch normally again.
$ifeoPath = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\topbar.exe'
if (Test-Path $ifeoPath) {
    Remove-ItemProperty -Path $ifeoPath -Name 'Debugger' -ErrorAction SilentlyContinue
    Write-Host "[OK] Removed IFEO redirect on topbar.exe." -ForegroundColor Green
}

if (Test-Path $backupXml) {
    schtasks.exe /Delete /TN "topbar" /F 2>$null | Out-Null
    schtasks.exe /Create /TN "topbar" /XML $backupXml /F | Out-Null
    Write-Host "[OK] Restored original WinRust '\topbar' task from backup." -ForegroundColor Green
} else {
    $topbarExe = Join-Path $env:ProgramFiles 'topbar\topbar.exe'
    $userId = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    $action = New-ScheduledTaskAction -Execute $topbarExe
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $userId
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
    $principal = New-ScheduledTaskPrincipal -UserId $userId -LogonType Interactive -RunLevel Highest
    Register-ScheduledTask -TaskName 'topbar' -Action $action -Trigger $trigger -Settings $settings -Principal $principal -Force | Out-Null
    Write-Host "[OK] Recreated default WinRust '\topbar' task pointing to $topbarExe." -ForegroundColor Green
}

schtasks.exe /Run /TN "topbar" | Out-Null
Write-Host "[OK] WinRust topbar started." -ForegroundColor Cyan
