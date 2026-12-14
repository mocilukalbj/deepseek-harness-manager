param(
    [switch]$BuildOnly,
    [switch]$ForceBuild,
    [switch]$Safe,
    [switch]$Normal,
    [switch]$Manage,
    [switch]$Web,
    [switch]$Tui,
    [switch]$SafeTui,
    [string]$OpenMode,
    [string]$Config,
    [string]$WebviewExe,
    [switch]$BuildWebView
)
$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$env:DSH_TAURI_ROOT = $root

# -OpenMode is a modifier (forwarded as --open-mode alongside the
# startup mode), not a mutually exclusive startup mode.
$modeCount = [int]$Safe.IsPresent + [int]$Normal.IsPresent + [int]$Manage.IsPresent +
    [int]$Web.IsPresent + [int]$Tui.IsPresent + [int]$SafeTui.IsPresent
if ($modeCount -gt 1) { throw 'Only one startup mode may be selected.' }

if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) {
    throw 'wsl.exe was not found. Install WSL with a Linux distribution first.'
}

if ($BuildWebView) {
    $buildWebViewCmd = Join-Path $root 'build-webview.cmd'
    if (-not (Test-Path -LiteralPath $buildWebViewCmd)) {
        throw "build-webview.cmd was not found: $buildWebViewCmd"
    }
    & $buildWebViewCmd
    if ($LASTEXITCODE -ne 0) { throw 'dsh-webview build failed. See the output above.' }
}

$wslArgs = @()
$backendJson = Join-Path $root 'backend.json'
if (Test-Path -LiteralPath $backendJson) {
    try {
        $backend = Get-Content -LiteralPath $backendJson -Raw | ConvertFrom-Json
        if ($backend.distribution) { $wslArgs += @('-d', [string]$backend.distribution) }
        if ($backend.user) { $wslArgs += @('--user', [string]$backend.user) }
    } catch {
        throw "backend.json is invalid: $($_.Exception.Message)"
    }
}

$wslRoot = (& wsl.exe @wslArgs -- wslpath -a $root 2>$null | Select-Object -Last 1)
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($wslRoot)) {
    throw 'Failed to resolve the repository path inside WSL with wslpath.'
}
$wslRoot = ([string]$wslRoot).Trim()

$scriptArgs = @()
if ($BuildOnly) { $scriptArgs += '--build-only' }
if ($ForceBuild) { $scriptArgs += '--force-build' }
if ($Safe) { $scriptArgs += '--safe' }
elseif ($Normal) { $scriptArgs += '--normal' }
elseif ($Manage) { $scriptArgs += '--manage' }
elseif ($Web) { $scriptArgs += '--web' }
elseif ($Tui) { $scriptArgs += '--tui' }
elseif ($SafeTui) { $scriptArgs += '--safe-tui' }
if ($OpenMode) { $scriptArgs += @('--open-mode', $OpenMode) }
if ($Config) { $scriptArgs += @('--config', $Config) }
if ($WebviewExe) { $scriptArgs += @('--webview-exe', $WebviewExe) }

& wsl.exe @wslArgs --cd $wslRoot -- bash ./Start-DSHM.sh @scriptArgs
exit $LASTEXITCODE
