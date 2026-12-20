# Launch Existan: Rust + SQLite standalone binary (web/dist embedded at compile time).
# STRICTLY pure ASCII (all bytes < 128) for Windows PowerShell 5.1.
param(
    [switch]$BuildWeb,
    [switch]$Rebuild,
    [switch]$DevWebDist,
    [switch]$NoPull,
    [string]$HostAddress = "127.0.0.1",
    [int]$Port = 8765,
    [string]$DbPath = "",
    [string]$PluginsDir = ""
)

$ErrorActionPreference = "Stop"

function Write-Log {
    param(
        [Parameter(Mandatory = $true)][ValidateSet("INFO", "STEP", "OK", "WARN", "ERR")]
        [string]$Level,
        [Parameter(Mandatory = $true)][string]$Message
    )
    $ts = Get-Date -Format "HH:mm:ss"
    switch ($Level) {
        "INFO" { $color = "Cyan";      $tag = "[INFO]" }
        "STEP" { $color = "Magenta";   $tag = "[STEP]" }
        "OK"   { $color = "Green";     $tag = "[OK]  " }
        "WARN" { $color = "Yellow";    $tag = "[WARN]" }
        "ERR"  { $color = "Red";       $tag = "[ERR] " }
    }
    Write-Host ("{0} {1} {2}" -f $ts, $tag, $Message) -ForegroundColor $color
}

Write-Host ""
Write-Host "========================================" -ForegroundColor Blue
Write-Host "       === EXISTAN LAUNCHER ===" -ForegroundColor Magenta
Write-Host "========================================" -ForegroundColor Blue
Write-Host ""

Set-Location $PSScriptRoot
Write-Log -Level "INFO" -Message ("Repo directory: {0}" -f $PWD.Path)

# Stay on main and fast-forward unless -NoPull.
$pulledNewCommits = $false
if ($NoPull) {
    Write-Log -Level "INFO" -Message "Skipping git checkout/pull (-NoPull)."
} else {
    $branch = (git rev-parse --abbrev-ref HEAD)
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Log -Level "INFO" -Message ("Current git branch: {0}" -f $branch)

    if ($branch -ne "main") {
        Write-Log -Level "STEP" -Message "Switching to main..."
        git checkout main
        if ($LASTEXITCODE -ne 0) {
            Write-Log -Level "ERR" -Message "git checkout main failed."
            exit $LASTEXITCODE
        }
        Write-Log -Level "OK" -Message "Now on main."
    } else {
        Write-Log -Level "OK" -Message "Already on main."
    }

    $headBefore = (git rev-parse HEAD)
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Log -Level "STEP" -Message "Pulling latest from origin/main (git pull --ff-only)..."
    git pull --ff-only
    if ($LASTEXITCODE -ne 0) {
        Write-Log -Level "ERR" -Message "git pull --ff-only failed."
        exit $LASTEXITCODE
    }

    $headAfter = (git rev-parse HEAD)
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $head = (git log -1 --oneline)
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    if ($headBefore -ne $headAfter) {
        $pulledNewCommits = $true
        Write-Log -Level "OK" -Message ("Pulled new commits: {0} -> {1}" -f $headBefore.Substring(0, 7), $headAfter.Substring(0, 7))
        Write-Log -Level "INFO" -Message ("HEAD is now: {0}" -f $head)
        Write-Log -Level "INFO" -Message "Will rebuild web/ and server-rs so the embedded binary matches origin/main."
    } else {
        Write-Log -Level "OK" -Message ("Up to date: {0}" -f $head)
    }
}

Write-Log -Level "INFO" -Message "Mode: Rust + SQLite standalone (server-rs)."

Write-Log -Level "STEP" -Message "Detecting cargo..."
$cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargoCmd) {
    Write-Log -Level "ERR" -Message "cargo is not available on PATH."
    Write-Log -Level "ERR" -Message "Install Rust from https://rustup.rs then re-open this shell."
    Write-Host ""
    Write-Host "  winget install Rustlang.Rustup" -ForegroundColor Yellow
    Write-Host "  # or: https://rustup.rs" -ForegroundColor Yellow
    Write-Host ""
    exit 1
}
$cargoVer = & cargo --version 2>&1
if ($LASTEXITCODE -ne 0) {
    Write-Log -Level "ERR" -Message "cargo --version failed."
    exit $LASTEXITCODE
}
Write-Log -Level "OK" -Message ("cargo: {0}" -f $cargoVer)

Write-Log -Level "STEP" -Message "Detecting Node.js and npm..."
$nodeCmd = Get-Command node -ErrorAction SilentlyContinue
$npmCmd = Get-Command npm -ErrorAction SilentlyContinue
if (-not $nodeCmd) {
    Write-Log -Level "ERR" -Message "node is not available on PATH."
    exit 1
}
if (-not $npmCmd) {
    Write-Log -Level "ERR" -Message "npm is not available on PATH."
    exit 1
}
$nodeVer = & node --version 2>&1
if ($LASTEXITCODE -ne 0) {
    Write-Log -Level "ERR" -Message "node --version failed."
    exit $LASTEXITCODE
}
$npmVer = & npm --version 2>&1
if ($LASTEXITCODE -ne 0) {
    Write-Log -Level "ERR" -Message "npm --version failed."
    exit $LASTEXITCODE
}
Write-Log -Level "OK" -Message ("Node: {0}" -f $nodeVer)
Write-Log -Level "OK" -Message ("npm:  {0}" -f $npmVer)

if (-not (Test-Path "web\package.json")) {
    Write-Log -Level "ERR" -Message "Missing web\package.json."
    exit 1
}
if (-not (Test-Path "server-rs\Cargo.toml")) {
    Write-Log -Level "ERR" -Message "Missing server-rs\Cargo.toml."
    exit 1
}

if (-not (Test-Path "web\node_modules")) {
    Write-Log -Level "STEP" -Message "web\node_modules missing - running npm install..."
    Push-Location "web"
    try {
        npm install
        if ($LASTEXITCODE -ne 0) {
            Write-Log -Level "ERR" -Message "npm install failed."
            exit $LASTEXITCODE
        }
    } finally {
        Pop-Location
    }
    Write-Log -Level "OK" -Message "npm install complete."
} else {
    Write-Log -Level "OK" -Message "web\node_modules already present."
}

# Build web BEFORE cargo so the UI is compiled into the binary.
# Also rebuild when git pull moved HEAD so the embedded UI matches origin/main.
$didWebBuild = $false
$needWebBuild = $BuildWeb -or $pulledNewCommits -or (-not (Test-Path "web\dist\index.html"))
if ($needWebBuild) {
    if ($pulledNewCommits -and -not $BuildWeb) {
        Write-Log -Level "STEP" -Message "HEAD changed after pull - rebuilding web (npm run build) for embed..."
    } else {
        Write-Log -Level "STEP" -Message "Building web (npm run build) before embedding into existan..."
    }
    Push-Location "web"
    try {
        npm run build
        if ($LASTEXITCODE -ne 0) {
            Write-Log -Level "ERR" -Message "npm run build failed."
            exit $LASTEXITCODE
        }
    } finally {
        Pop-Location
    }
    Write-Log -Level "OK" -Message "web\dist ready for embed."
    $didWebBuild = $true
} else {
    Write-Log -Level "OK" -Message "web\dist already present (pass -BuildWeb to rebuild before embed)."
}

$releaseBin = "server-rs\target\release\existan.exe"
if (-not (Test-Path $releaseBin)) {
    $releaseBin = "server-rs\target\release\existan"
}
# Rebuild Rust when asked, when pull moved HEAD, when binary is missing, or when web was just rebuilt.
$needRustBuild = $Rebuild -or $pulledNewCommits -or $didWebBuild -or (-not (Test-Path $releaseBin))

if ($DbPath -eq "") {
    $DbPath = Join-Path $PWD.Path "existan.db"
}

$env:EXISTAN_DB_PATH = $DbPath
$env:EXISTAN_HOST = $HostAddress
$env:EXISTAN_PORT = [string]$Port

if ($PluginsDir -ne "") {
    if (-not [System.IO.Path]::IsPathRooted($PluginsDir)) {
        $PluginsDir = Join-Path $PWD.Path $PluginsDir
    }
    $env:EXISTAN_PLUGINS_DIR = $PluginsDir
    Write-Log -Level "INFO" -Message ("EXISTAN_PLUGINS_DIR = {0} (-PluginsDir)" -f $env:EXISTAN_PLUGINS_DIR)
} elseif (Test-Path Env:EXISTAN_PLUGINS_DIR) {
    Write-Log -Level "INFO" -Message ("EXISTAN_PLUGINS_DIR = {0} (from environment)" -f $env:EXISTAN_PLUGINS_DIR)
} else {
    Write-Log -Level "INFO" -Message "EXISTAN_PLUGINS_DIR unset (default ./plugins relative to the process cwd)."
}

if ($DevWebDist) {
    $webDist = Join-Path $PWD.Path "web\dist"
    $env:EXISTAN_WEB_DIST = $webDist
    Write-Log -Level "INFO" -Message ("EXISTAN_WEB_DIST = {0} (-DevWebDist disk override)" -f $env:EXISTAN_WEB_DIST)
} else {
    if (Test-Path Env:EXISTAN_WEB_DIST) {
        # Keep an explicitly exported EXISTAN_WEB_DIST from the parent shell.
        Write-Log -Level "INFO" -Message ("EXISTAN_WEB_DIST = {0} (from environment)" -f $env:EXISTAN_WEB_DIST)
    } else {
        Write-Log -Level "INFO" -Message "EXISTAN_WEB_DIST unset (serving embedded web/dist from the binary)."
    }
}

Write-Log -Level "INFO" -Message ("EXISTAN_DB_PATH  = {0}" -f $env:EXISTAN_DB_PATH)
Write-Log -Level "INFO" -Message ("EXISTAN_HOST     = {0}" -f $env:EXISTAN_HOST)
Write-Log -Level "INFO" -Message ("EXISTAN_PORT     = {0}" -f $env:EXISTAN_PORT)

Write-Host ""
if ($needRustBuild) {
    Write-Log -Level "STEP" -Message "Building server-rs (cargo build --release) with embedded web/dist..."
    Push-Location "server-rs"
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) {
            Write-Log -Level "ERR" -Message "cargo build --release failed."
            exit $LASTEXITCODE
        }
    } finally {
        Pop-Location
    }
    Write-Log -Level "OK" -Message "Release binary ready."
}

$exe = "server-rs\target\release\existan.exe"
if (-not (Test-Path $exe)) {
    $exe = "server-rs\target\release\existan"
}
if (-not (Test-Path $exe)) {
    Write-Log -Level "ERR" -Message "Release binary not found after build."
    exit 1
}

Write-Log -Level "STEP" -Message ("Starting standalone binary: {0}" -f $exe)
Write-Log -Level "INFO" -Message ("Open http://{0}:{1}" -f $HostAddress, $Port)
Write-Host ""
& $exe
exit $LASTEXITCODE
