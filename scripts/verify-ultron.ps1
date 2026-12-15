<#
.SYNOPSIS
Repeatable verification gate for Ultron (Rust workspace, AST health scan, frontend lint, SPA size, silent-catch guard).
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if (-not (($env:PATH -split ';') -contains $cargoBin)) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
    $env:RUSTFLAGS = "-D warnings"
    $env:NO_PROXY = "127.0.0.1,localhost"
    $env:no_proxy = "127.0.0.1,localhost"

    Write-Host "[1/5] Running Rust workspace test suite (cargo test --workspace --offline --no-fail-fast)..."
    cargo test --workspace --offline --no-fail-fast
    if ($LASTEXITCODE -ne 0) {
        throw "cargo test failed with exit code $LASTEXITCODE"
    }

    $releaseExe = Join-Path $repoRoot "target\release\ultron.exe"
    $installedExe = Join-Path $env:USERPROFILE ".cargo\bin\ultron.exe"
    if (Test-Path $releaseExe) {
        $ultronExe = $releaseExe
    } elseif (Test-Path $installedExe) {
        $ultronExe = $installedExe
    } else {
        throw "ultron.exe not found at $releaseExe or $installedExe"
    }

    Write-Host "[2/5] Running Ultron AST scan via $ultronExe..."
    $scanRaw = (& $ultronExe --path $repoRoot scan --format json) | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "ultron scan failed with exit code $LASTEXITCODE"
    }
    $scan = $scanRaw | ConvertFrom-Json
    Write-Host ("Scan metrics: health_score={0:N2}, files={1}, edges={2}, cycles={3}, anti_patterns={4}" -f `
        $scan.health_score, $scan.files_count, $scan.edges_count, $scan.cycles_count, $scan.anti_patterns_count)

    if ($scan.cycles_count -ne 0) {
        throw "Expected cycles_count == 0, got $($scan.cycles_count)"
    }
    if ($scan.health_score -lt 80.0) {
        throw "Expected health_score >= 80.0, got $($scan.health_score)"
    }
    if ($scan.anti_patterns_count -gt 4) {
        throw "Expected anti_patterns_count <= 4, got $($scan.anti_patterns_count)"
    }

    Write-Host "[3/5] Running oxlint on crates/ultron-web/frontend/app.js..."
    npx --yes oxlint -c .oxlintrc.json crates/ultron-web/frontend/app.js
    if ($LASTEXITCODE -ne 0) {
        throw "oxlint failed with exit code $LASTEXITCODE"
    }

    Write-Host "[4/5] Checking embedded SPA line budget (< 1200 lines)..."
    $spaFiles = @(
        "crates\ultron-web\frontend\index.html",
        "crates\ultron-web\frontend\style.css",
        "crates\ultron-web\frontend\app.js"
    )
    $totalLines = 0
    foreach ($file in $spaFiles) {
        $lineCount = (Get-Content -LiteralPath $file -Encoding UTF8 | Measure-Object -Line).Lines
        $totalLines += $lineCount
        Write-Host "  $file : $lineCount lines"
    }
    Write-Host "  Total SPA lines: $totalLines"
    if ($totalLines -ge 1200) {
        throw "SPA total lines ($totalLines) must stay strictly below 1200"
    }

    Write-Host "[5/5] Checking app.js for silent catch blocks..."
    $appJs = Get-Content -LiteralPath "crates\ultron-web\frontend\app.js" -Raw -Encoding UTF8
    $emptyCatchMatches = [regex]::Matches($appJs, 'catch\s*(?:\([^)]*\))?\s*\{\s*\}')
    $promiseEmptyMatches = [regex]::Matches($appJs, '\.catch\s*\(\s*(?:\([^)]*\)|[A-Za-z0-9_$]+)\s*=>\s*\{\s*\}\s*\)')
    $silentTotal = $emptyCatchMatches.Count + $promiseEmptyMatches.Count
    if ($silentTotal -ne 0) {
        throw "Found $silentTotal silent catch block(s) in crates/ultron-web/frontend/app.js"
    }

    Write-Host "VERIFY_ULTRON_PASS: all 5 gates green."
}
finally {
    Pop-Location
}
