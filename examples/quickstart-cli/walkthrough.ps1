#!/usr/bin/env pwsh
<#
.SYNOPSIS
    End-to-end SystemCircuit CLI (`sc`) quickstart walkthrough.
.DESCRIPTION
    Runs `sc version`, `sc plugins`, multi-format `sc import` (worked example,
    C# and Rust gold OTLP, Datadog, Kusto), `sc graph`, `sc compare`,
    `sc simulate` (`branch_b -> 10ms` vs `branch_a -> 30ms`), `sc prune`,
    `sc view`, and `sc experiment plan` against an isolated temporary store.
#>
[CmdletBinding()]
param(
    [switch]$KeepTemp
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

# Ensure Cargo binaries are on PATH when available.
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $cargoBin) {
    $env:PATH = "$cargoBin;$env:PATH"
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$manifestPath = Join-Path $PSScriptRoot "experiment-manifest.json"

# Prefer prebuilt `sc.exe` for speed; fall back to `cargo run`.
$releaseBin = Join-Path $repoRoot "target\release\sc.exe"
$debugBin = Join-Path $repoRoot "target\debug\sc.exe"
$scBin = if (Test-Path $releaseBin) {
    $releaseBin
} elseif (Test-Path $debugBin) {
    $debugBin
} else {
    $null
}

function Invoke-Sc {
    param([string[]]$ScArgs)
    if ($null -ne $scBin) {
        $output = & $scBin @ScArgs
    } else {
        $output = & cargo run --quiet --manifest-path (Join-Path $repoRoot "Cargo.toml") -p systemcircuit-cli -- @ScArgs
    }
    if ($LASTEXITCODE -ne 0) {
        throw "sc failed with exit code $LASTEXITCODE for args: $($ScArgs -join ' ')"
    }
    return ($output -join "`n")
}

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("sc-quickstart-" + [System.Guid]::NewGuid().ToString("N").Substring(0, 8))
$storeDir = Join-Path $tempRoot "runs"
$outDir = Join-Path $tempRoot "out"
New-Item -ItemType Directory -Path $storeDir -Force | Out-Null
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

try {
    Write-Host "=== SystemCircuit CLI Walkthrough ===" -ForegroundColor Cyan
    Write-Host "Temporary workspace: $tempRoot"

    Write-Host "`n[1/9] sc version" -ForegroundColor Yellow
    $versionJson = Invoke-Sc @("version")
    Write-Output $versionJson

    Write-Host "`n[2/9] sc plugins" -ForegroundColor Yellow
    $pluginsJson = Invoke-Sc @("plugins")
    Write-Output $pluginsJson

    Write-Host "`n[3/9] sc import (worked example + C#/Rust gold OTLP + Datadog + Kusto)" -ForegroundColor Yellow
    $workedImport = Invoke-Sc @(
        "import", (Join-Path $repoRoot "fixtures\synthetic\worked_example.json"),
        "--run", "worked-example",
        "--store", $storeDir
    )
    Write-Host "  worked-example:"
    Write-Output $workedImport

    $csharpImport = Invoke-Sc @(
        "import", (Join-Path $repoRoot "fixtures\migration\traces\csharp-order-gold.otlp.json"),
        "--run", "csharp-gold",
        "--format", "otlp",
        "--store", $storeDir
    )
    Write-Host "  csharp-gold (otlp):"
    Write-Output $csharpImport

    $rustImport = Invoke-Sc @(
        "import", (Join-Path $repoRoot "fixtures\migration\traces\rust-order-gold.otlp.json"),
        "--run", "rust-gold",
        "--format", "otlp",
        "--store", $storeDir
    )
    Write-Host "  rust-gold (otlp):"
    Write-Output $rustImport

    $datadogImport = Invoke-Sc @(
        "import", (Join-Path $repoRoot "fixtures\synthetic\vendors\datadog.json"),
        "--run", "vendor-datadog",
        "--format", "datadog",
        "--store", $storeDir
    )
    Write-Host "  vendor-datadog (datadog):"
    Write-Output $datadogImport

    $kustoImport = Invoke-Sc @(
        "import", (Join-Path $repoRoot "fixtures\synthetic\vendors\kusto.json"),
        "--run", "vendor-kusto",
        "--format", "kusto",
        "--store", $storeDir
    )
    Write-Host "  vendor-kusto (kusto):"
    Write-Output $kustoImport

    Write-Host "`n[4/9] sc graph (worked-example)" -ForegroundColor Yellow
    $graphJson = Invoke-Sc @(
        "graph",
        "--run", "worked-example",
        "--store", $storeDir
    )
    $graphObj = $graphJson | ConvertFrom-Json
    Write-Host ("  trace_id={0} nodes={1} edges={2} critical_path=[{3}] critical_path_duration_ns={4}" -f `
        $graphObj.trace_id, `
        $graphObj.graph.nodes.Count, `
        $graphObj.graph.edges.Count, `
        ($graphObj.critical_path.critical_path_node_ids -join " -> "), `
        $graphObj.critical_path.critical_path_duration_ns)

    Write-Host "`n[5/9] sc compare (csharp-gold vs rust-gold with operation mapping)" -ForegroundColor Yellow
    $compareJson = Invoke-Sc @(
        "compare",
        "--baseline", "csharp-gold",
        "--candidate", "rust-gold",
        "--mapping", (Join-Path $repoRoot "fixtures\migration\operation-mapping.v1.json"),
        "--store", $storeDir
    )
    $comparePath = Join-Path $outDir "compare.json"
    [System.IO.File]::WriteAllText($comparePath, $compareJson, [System.Text.UTF8Encoding]::new($false))
    $compareObj = $compareJson | ConvertFrom-Json
    Write-Host ("  baseline={0} candidate={1} compared_operations={2} warnings={3}" -f `
        $compareObj.baseline_run_id, `
        $compareObj.candidate_run_id, `
        $compareObj.operation_comparisons.Count, `
        $compareObj.warnings.Count)

    Write-Host "`n[6/9] sc simulate (branch_b -> 10ms vs branch_a -> 30ms)" -ForegroundColor Yellow
    $simBranchBJson = Invoke-Sc @(
        "simulate",
        "--run", "worked-example",
        "--node", "branch_b",
        "--duration-ms", "10",
        "--store", $storeDir
    )
    $simBranchBObj = $simBranchBJson | ConvertFrom-Json
    Write-Host ("  branch_b -> 10ms (non-critical): baseline_ns={0} simulated_ns={1} savings_ns={2} path_switched={3} critical_path=[{4}]" -f `
        $simBranchBObj.baseline_critical_path_ns, `
        $simBranchBObj.simulated_critical_path_ns, `
        $simBranchBObj.predicted_savings_ns, `
        $simBranchBObj.path_switched, `
        ($simBranchBObj.simulated_critical_nodes -join " -> "))

    $simBranchAJson = Invoke-Sc @(
        "simulate",
        "--run", "worked-example",
        "--node", "branch_a",
        "--duration-ms", "30",
        "--store", $storeDir
    )
    $simBranchAPath = Join-Path $outDir "simulate-branch-a.json"
    [System.IO.File]::WriteAllText($simBranchAPath, $simBranchAJson, [System.Text.UTF8Encoding]::new($false))
    $simBranchAObj = $simBranchAJson | ConvertFrom-Json
    Write-Host ("  branch_a -> 30ms (critical):     baseline_ns={0} simulated_ns={1} savings_ns={2} path_switched={3} critical_path=[{4}]" -f `
        $simBranchAObj.baseline_critical_path_ns, `
        $simBranchAObj.simulated_critical_path_ns, `
        $simBranchAObj.predicted_savings_ns, `
        $simBranchAObj.path_switched, `
        ($simBranchAObj.simulated_critical_nodes -join " -> "))

    Write-Host "`n[7/9] sc prune (worked-example, --min-share-bps 1500)" -ForegroundColor Yellow
    $pruneJson = Invoke-Sc @(
        "prune",
        "--run", "worked-example",
        "--min-share-bps", "1500",
        "--store", $storeDir
    )
    $pruneObj = $pruneJson | ConvertFrom-Json
    Write-Host ("  retained_nodes={0} collapsed_groups={1} min_share_bps={2} original_critical_path_ns={3}" -f `
        $pruneObj.retained_node_ids.Count, `
        $pruneObj.collapsed_groups.Count, `
        $pruneObj.min_share_bps, `
        $pruneObj.original_critical_path_ns)

    Write-Host "`n[8/9] sc view (standalone XSS-safe HTML explorer)" -ForegroundColor Yellow
    $htmlOut = Join-Path $outDir "worked-example-explorer.html"
    $viewJson = Invoke-Sc @(
        "view",
        "--run", "worked-example",
        "--out", $htmlOut,
        "--simulation", $simBranchAPath,
        "--store", $storeDir
    )
    Write-Output $viewJson

    Write-Host "`n[9/9] sc experiment plan (policy validation without execution)" -ForegroundColor Yellow
    $planJson = Invoke-Sc @(
        "experiment", "plan",
        $manifestPath,
        "--now-utc", "2026-06-01T00:00:00Z"
    )
    Write-Output $planJson

    Write-Host "`nWalkthrough completed cleanly!" -ForegroundColor Green
}
finally {
    if (-not $KeepTemp -and (Test-Path $tempRoot)) {
        Remove-Item -Path $tempRoot -Recurse -Force
    } elseif ($KeepTemp) {
        Write-Host "Kept temporary workspace at: $tempRoot" -ForegroundColor Cyan
    }
}
