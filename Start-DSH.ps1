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
    [string]$Lang,
    [string]$Config,
    [string]$WebviewExe,
    [switch]$BuildWebView
)
$ErrorActionPreference = 'Stop'

function Resolve-UiLang {
    param([string]$Candidate)
    if ([string]::IsNullOrWhiteSpace($Candidate)) { return '' }
    $norm = ($Candidate.Trim().Split('@')[0].Split('.')[0]).ToLowerInvariant().Replace('_', '-')
    if ($norm -eq '' -or $norm -eq 'auto') { return '' }
    if ($norm -in @('zh-tw','zh-hk','zh-mo','zh-hant','tw','hk','cht','tc') -or
        $norm.StartsWith('zh-tw-') -or $norm.StartsWith('zh-hk-') -or
        $norm.StartsWith('zh-mo-') -or $norm.StartsWith('zh-hant-')) {
        return 'zh-TW'
    }
    if ($norm -in @('zh','cn','chs','sc') -or $norm.StartsWith('zh-')) {
        return 'zh-CN'
    }
    return 'en'
}

$hostCulture = [System.Globalization.CultureInfo]::CurrentUICulture.Name
$uiLang = Resolve-UiLang $Lang
if (-not $uiLang) { $uiLang = Resolve-UiLang $env:DSHM_LANG }
if (-not $uiLang) { $uiLang = Resolve-UiLang $hostCulture }
if (-not $uiLang) { $uiLang = 'en' }

function Get-LocalizedText {
    param([string]$ZhCn, [string]$ZhTw, [string]$En)
    switch ($uiLang) {
        'zh-CN' { return $ZhCn }
        'zh-TW' { return $ZhTw }
        default { return $En }
    }
}

$root = $PSScriptRoot
$env:DSH_TAURI_ROOT = $root

# -OpenMode is a modifier (forwarded as --open-mode alongside the
# startup mode), not a mutually exclusive startup mode.
$modeCount = [int]$Safe.IsPresent + [int]$Normal.IsPresent + [int]$Manage.IsPresent +
    [int]$Web.IsPresent + [int]$Tui.IsPresent + [int]$SafeTui.IsPresent
if ($modeCount -gt 1) {
    throw (Get-LocalizedText `
        '启动模式只能选择一种。' `
        '啟動模式只能選擇一種。' `
        'Only one startup mode may be selected.')
}

if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) {
    throw (Get-LocalizedText `
        '未找到 wsl.exe，请先安装 WSL 和 Linux 发行版。' `
        '未找到 wsl.exe，請先安裝 WSL 與 Linux 發行版。' `
        'wsl.exe was not found. Install WSL with a Linux distribution first.')
}

if ($BuildWebView) {
    $buildWebViewCmd = Join-Path $root 'build-webview.cmd'
    if (-not (Test-Path -LiteralPath $buildWebViewCmd)) {
        throw (Get-LocalizedText `
            "未找到 build-webview.cmd：$buildWebViewCmd" `
            "未找到 build-webview.cmd：$buildWebViewCmd" `
            "build-webview.cmd was not found: $buildWebViewCmd")
    }
    & $buildWebViewCmd
    if ($LASTEXITCODE -ne 0) {
        throw (Get-LocalizedText `
            'dsh-webview 构建失败，请查看上方输出。' `
            'dsh-webview 建置失敗，請檢視上方輸出。' `
            'dsh-webview build failed. See the output above.')
    }
}

$wslArgs = @()
$backendJson = Join-Path $root 'backend.json'
if (Test-Path -LiteralPath $backendJson) {
    try {
        $backend = Get-Content -LiteralPath $backendJson -Raw | ConvertFrom-Json
        if ($backend.distribution) { $wslArgs += @('-d', [string]$backend.distribution) }
        if ($backend.user) { $wslArgs += @('--user', [string]$backend.user) }
    } catch {
        $errMsg = $_.Exception.Message
        throw (Get-LocalizedText `
            "backend.json 格式无效：$errMsg" `
            "backend.json 格式無效：$errMsg" `
            "backend.json is invalid: $errMsg")
    }
}

$wslRoot = (& wsl.exe @wslArgs -- wslpath -a $root 2>$null | Select-Object -Last 1)
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($wslRoot)) {
    throw (Get-LocalizedText `
        '无法通过 wslpath 在 WSL 中解析仓库路径。' `
        '無法透過 wslpath 在 WSL 中解析儲存庫路徑。' `
        'Failed to resolve the repository path inside WSL with wslpath.')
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
if ($Lang) { $scriptArgs += @('--lang', $Lang) }
if ($Config) { $scriptArgs += @('--config', $Config) }
if ($WebviewExe) { $scriptArgs += @('--webview-exe', $WebviewExe) }

if ($hostCulture -match '^[A-Za-z0-9_-]+$') {
    & wsl.exe @wslArgs --cd $wslRoot -- env "DSHM_HOST_LANG=$hostCulture" bash ./Start-DSHM.sh @scriptArgs
} else {
    & wsl.exe @wslArgs --cd $wslRoot -- bash ./Start-DSHM.sh @scriptArgs
}
exit $LASTEXITCODE
