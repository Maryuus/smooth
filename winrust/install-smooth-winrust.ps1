#Requires -Version 5.1
<#
.SYNOPSIS
    Installs Smooth (--winrust) as WinRust's update-proof taskbar replacement without modifying WinRust binaries.
.DESCRIPTION
    - If smooth.exe is present next to this script (or in ..\target\release\smooth.exe, or passed via -SourceExe), uses it locally.
    - Otherwise automatically downloads the latest precompiled smooth.exe from GitHub Releases (Maryuus/smooth).
    - Backs up WinRust's original '\topbar' Scheduled Task once, repoints it to Smooth (--winrust) at Limited RunLevel,
      registers an IFEO Debugger redirect on topbar.exe (so rs-shell always launches Smooth), and swaps live.
#>
param(
    [string]$SourceExe  = '',
    [string]$ReleaseUrl = 'https://github.com/Maryuus/smooth/releases/latest/download/smooth.exe',
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'SmoothWinRust'),
    [string]$SmoothData = (Join-Path $env:LOCALAPPDATA 'Smooth'),
    [string]$TargetUser = "$env:USERDOMAIN\$env:USERNAME",
    [switch]$SkipLaunch
)

$ErrorActionPreference = 'Stop'

# Resolve local smooth.exe before elevating so UAC runs against a concrete file path.
if (-not $SourceExe) {
    $candidates = @(
        (Join-Path $PSScriptRoot 'smooth.exe'),
        (Join-Path $PSScriptRoot '..\target\release\smooth.exe'),
        (Join-Path $PSScriptRoot '..\smooth\target\release\smooth.exe')
    )
    $SourceExe = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}

if (-not $SourceExe -or -not (Test-Path $SourceExe)) {
    Write-Host "[INFO] Local smooth.exe not found; downloading latest release from $ReleaseUrl ..." -ForegroundColor Cyan
    $dlDir = Join-Path $env:TEMP 'SmoothWinRust-Download'
    New-Item -ItemType Directory -Force -Path $dlDir | Out-Null
    $SourceExe = Join-Path $dlDir 'smooth.exe'
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -Uri $ReleaseUrl -OutFile $SourceExe -UseBasicParsing
    $hdr = [System.IO.File]::ReadAllBytes($SourceExe)
    if ($hdr.Length -lt 100000 -or $hdr[0] -ne 0x4D -or $hdr[1] -ne 0x5A) {
        throw "Downloaded file from $ReleaseUrl is not a valid Windows executable."
    }
    Write-Host "[OK] Downloaded smooth.exe ($([math]::Round($hdr.Length / 1MB, 2)) MB)" -ForegroundColor Green
}

$resolvedSrc = (Resolve-Path $SourceExe).Path

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)
if (-not $isAdmin) {
    $argList = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -SourceExe `"$resolvedSrc`" -InstallDir `"$InstallDir`" -SmoothData `"$SmoothData`" -TargetUser `"$TargetUser`""
    if ($SkipLaunch) { $argList += " -SkipLaunch" }
    $p = Start-Process powershell.exe -Verb RunAs -ArgumentList $argList -PassThru -Wait
    exit $p.ExitCode
}

$targetExe = Join-Path $InstallDir 'smooth.exe'
$backupXml = Join-Path $InstallDir 'topbar-task-backup.xml'
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

# 1. Backup original WinRust \topbar task ONCE.
if (-not (Test-Path $backupXml)) {
    $existing = schtasks.exe /Query /TN "topbar" /XML 2>$null
    if ($LASTEXITCODE -eq 0 -and $existing) {
        $existing | Out-File -FilePath $backupXml -Encoding Unicode
        Write-Host "[OK] Backed up original WinRust '\topbar' task to $backupXml" -ForegroundColor Green
    }
}

# 2. Stop running Smooth (if updating) and copy the new binary.
if (Test-Path $targetExe) {
    & $targetExe --quit 2>$null
    Start-Sleep -Milliseconds 350
}
Get-Process -Name 'smooth' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 250
Copy-Item -Path $resolvedSrc -Destination $targetExe -Force
Write-Host "[OK] Installed Smooth to $targetExe" -ForegroundColor Green

# 3. Create RAM-optimized Smooth config.toml ONLY if none exists yet.
$smoothCfg = Join-Path $SmoothData 'config.toml'
if (-not (Test-Path $smoothCfg)) {
    New-Item -ItemType Directory -Force -Path $SmoothData | Out-Null
    @"
[general]
replace_taskbar = true
win_key = true
alt_tab = true
media_keys = true
clips_key = true
updates = false
winrust = true
winrust_clean_factory = true
winrust_settings = true

[look]
theme = "dark"
glass = "live"
tint = 0.43

[bar]
edge = "bottom"
top_pill = true
margin = 4.0

[search]
# WinRust disables WSearch; rs-launcher (Alt+Space) provides instant NTFS search with zero duplicate index.
files = false
recent = true
all_apps = true
"@ | Out-File -FilePath $smoothCfg -Encoding UTF8
    Write-Host "[OK] Created RAM-optimized config at $smoothCfg" -ForegroundColor Green
}

# 4. Point the '\topbar' Scheduled Task to Smooth (--winrust) at Limited (non-elevated) RunLevel.
$action    = New-ScheduledTaskAction -Execute $targetExe -Argument '--winrust' -WorkingDirectory $InstallDir
$trigger   = New-ScheduledTaskTrigger -AtLogOn -User $TargetUser
$settings  = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew
$principal = New-ScheduledTaskPrincipal -UserId $TargetUser -LogonType Interactive -RunLevel Limited

Register-ScheduledTask -TaskName 'topbar' -Action $action -Trigger $trigger -Settings $settings -Principal $principal -Force | Out-Null
Write-Host "[OK] Repointed Scheduled Task '\topbar' -> $targetExe --winrust" -ForegroundColor Green

# 5. Register IFEO redirect on topbar.exe so rs-shell always launches Smooth even after WinRust updates.
$ifeoPath = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\topbar.exe'
New-Item -Path $ifeoPath -Force | Out-Null
Set-ItemProperty -Path $ifeoPath -Name 'Debugger' -Value "`"$targetExe`" --winrust-ifeo" -Type String
Write-Host "[OK] Registered IFEO redirect on topbar.exe -> $targetExe --winrust-ifeo" -ForegroundColor Green

if (-not $SkipLaunch) {
    # 6. Swap live: stop topbar.exe (and its companions), launch Smooth via \topbar task.
    Get-Process -Name 'topbar', 'oxid-settings', 'rusty-lyrics' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 250
    schtasks.exe /Run /TN "topbar" | Out-Null
    Start-Sleep -Seconds 3
    $proc = Get-Process -Name 'smooth' -ErrorAction SilentlyContinue
    if ($proc) {
        $ws   = [math]::Round($proc.WorkingSet64 / 1MB, 1)
        $priv = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
        Write-Host "[OK] Smooth is running (PID $($proc.Id), Priv = ${priv} MB, WS = ${ws} MB) under WinRust!" -ForegroundColor Cyan
    } else {
        Write-Warning "Smooth did not stay running; check $SmoothData\crash.log or run restore-winrust-topbar.ps1"
        exit 1
    }
}
