#Requires -Version 5.1
<#
.SYNOPSIS
    Windows PowerShell wrapper for scripts/check.sh via Git Bash (avoids WSL bash).
.EXAMPLE
    .\scripts\check.ps1 --quick
    .\scripts\check.ps1 --full
#>
$ErrorActionPreference = 'Stop'

$candidates = @(
    'C:\Program Files\Git\bin\bash.exe',
    'C:\Program Files (x86)\Git\bin\bash.exe'
)
$gitBash = $candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $gitBash) {
    $gitCmd = Get-Command git.exe -ErrorAction SilentlyContinue
    if ($gitCmd) {
        $gitRoot = Split-Path -Parent (Split-Path -Parent $gitCmd.Source)
        $fromGit = Join-Path $gitRoot 'bin\bash.exe'
        if (Test-Path -LiteralPath $fromGit) {
            $gitBash = $fromGit
        }
    }
}
if (-not $gitBash) {
    throw '未找到 Git Bash（预期位于 C:\Program Files\Git\bin\bash.exe）；请安装 Git for Windows 或直接运行 Git Bash。'
}

$scriptPath = Join-Path $PSScriptRoot 'check.sh'
& $gitBash $scriptPath @args
exit $LASTEXITCODE
