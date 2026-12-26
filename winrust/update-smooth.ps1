#Requires -Version 5.1
<#
.SYNOPSIS
    Rebases the winrust-custom branch onto upstream fursonek/smooth, tests, builds release, and redeploys.
#>
param(
    [string]$UpstreamRemote = 'upstream',
    [switch]$ForceRebuild,
    [switch]$CheckOnly
)

$ErrorActionPreference = 'Stop'

$extraPaths = @("$env:USERPROFILE\.cargo\bin")
$mingit = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Directory -Filter "Git.MinGit*" -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName "cmd" } | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($mingit) { $extraPaths += $mingit }
$winlibs = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Directory -Filter "BrechtSanders.WinLibs*" -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName "mingw64\bin" } | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($winlibs) { $extraPaths += $winlibs }
$env:PATH = ($extraPaths -join ';') + ';' + $env:PATH

$repoDir = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Push-Location $repoDir
try {
    $dirty = git status --porcelain
    if ($dirty) {
        throw "Uncommitted changes detected in $repoDir. Commit or stash them before updating."
    }

    # Ensure upstream remote points to fursonek/smooth
    $hasUpstream = (git remote) -contains $UpstreamRemote
    if (-not $hasUpstream) {
        git remote add $UpstreamRemote https://github.com/fursonek/smooth.git
    }

    Write-Host "[1/5] Fetching latest commits from fursonek/smooth..." -ForegroundColor Cyan
    git fetch $UpstreamRemote main
    if ($LASTEXITCODE -ne 0) { throw "git fetch failed." }

    $behind = [int](git rev-list --count "HEAD..$UpstreamRemote/main")
    if ($behind -eq 0 -and -not $ForceRebuild) {
        Write-Host "[OK] Already up to date with upstream fursonek/smooth." -ForegroundColor Green
        exit 0
    }

    Write-Host "[INFO] $behind new upstream commit(s) available." -ForegroundColor Yellow
    if ($CheckOnly) {
        git log --oneline "HEAD..$UpstreamRemote/main"
        exit 0
    }

    $backupBranch = "backup-$(Get-Date -Format 'yyyyMMdd-HHmmss')"
    git branch $backupBranch | Out-Null
    Write-Host "[2/5] Created backup branch '$backupBranch'." -ForegroundColor Green

    if ($behind -gt 0) {
        Write-Host "[3/5] Rebasing winrust-custom onto $UpstreamRemote/main..." -ForegroundColor Cyan
        git rebase "$UpstreamRemote/main"
        if ($LASTEXITCODE -ne 0) {
            git rebase --abort 2>$null
            throw "Merge conflict during rebase. Aborted cleanly; live Smooth is untouched."
        }
    }

    Write-Host "[4/5] Running workspace tests and release build..." -ForegroundColor Cyan
    cargo test --workspace
    if ($LASTEXITCODE -ne 0) {
        git reset --hard $backupBranch | Out-Null
        throw "Tests failed; rolled back to '$backupBranch'."
    }
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        git reset --hard $backupBranch | Out-Null
        throw "Build failed; rolled back to '$backupBranch'."
    }

    Write-Host "[5/5] Deploying updated smooth.exe..." -ForegroundColor Cyan
} finally {
    Pop-Location
}

& (Join-Path $PSScriptRoot 'install-smooth-winrust.ps1') -SourceExe (Join-Path $repoDir 'target\release\smooth.exe')
Write-Host "[OK] Smooth updated and deployed!" -ForegroundColor Green
