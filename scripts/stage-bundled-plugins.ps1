param(
    [Parameter(Mandatory = $true)]
    [string]$DestDir,
    [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
)

$ErrorActionPreference = "Stop"

$pluginsSrcRoot = Join-Path $RepoRoot "plugins"
if (!(Test-Path $pluginsSrcRoot)) {
    throw "Source plugins directory not found: $pluginsSrcRoot"
}

$bundledPacks = @(
    "agent-reach",
    "airlock-image",
    "airlock-notebook",
    "codebase-memory",
    "greenci",
    "scrapling"
)

$excludedDirNames = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
foreach ($d in @(".git", ".venv", "venv", "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", "tests", ".airlock", ".imageair", "node_modules")) {
    [void]$excludedDirNames.Add($d)
}

function Copy-CleanPluginTree {
    param(
        [string]$SourceDir,
        [string]$TargetDir
    )
    New-Item -ItemType Directory -Path $TargetDir -Force | Out-Null
    foreach ($entry in Get-ChildItem -LiteralPath $SourceDir -Force) {
        if ($entry.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
            continue
        }
        if ($entry.PSIsContainer) {
            if ($excludedDirNames.Contains($entry.Name)) {
                continue
            }
            Copy-CleanPluginTree -SourceDir $entry.FullName -TargetDir (Join-Path $TargetDir $entry.Name)
        } else {
            if ($entry.Name -like "*.pyc" -or $entry.Name -like "*.pyo" -or $entry.Name -like "*test_*.py" -or $entry.Name -eq ".airlock-meta.json") {
                continue
            }
            Copy-Item -LiteralPath $entry.FullName -Destination (Join-Path $TargetDir $entry.Name) -Force
        }
    }
}

if (Test-Path $DestDir) {
    Remove-Item -LiteralPath $DestDir -Recurse -Force
}
New-Item -ItemType Directory -Path $DestDir -Force | Out-Null

foreach ($pack in $bundledPacks) {
    $srcPackDir = Join-Path $pluginsSrcRoot $pack
    $dstPackDir = Join-Path $DestDir $pack
    if (!(Test-Path $srcPackDir)) {
        throw "Expected bundled plugin directory missing: $srcPackDir"
    }
    Copy-CleanPluginTree -SourceDir $srcPackDir -TargetDir $dstPackDir

    $manifestPath = Join-Path $dstPackDir "plugin.json"
    if (!(Test-Path $manifestPath)) {
        throw "Staged plugin missing plugin.json: $manifestPath"
    }
}

$forbidden = Get-ChildItem -LiteralPath $DestDir -Recurse -Force | Where-Object {
    ($_.PSIsContainer -and ($_.Name -eq ".venv" -or $_.Name -eq "__pycache__" -or $_.Name -eq ".pytest_cache" -or $_.Name -eq "tests")) -or
    (-not $_.PSIsContainer -and ($_.Extension -eq ".pyc" -or $_.Extension -eq ".pyo"))
}
if ($forbidden) {
    $sample = ($forbidden | Select-Object -First 5 | ForEach-Object { $_.FullName }) -join ", "
    throw "Forbidden runtime/test artifacts found in staged plugins: $sample"
}

Write-Host "Staged $($bundledPacks.Count) bundled plugins cleanly to $DestDir" -ForegroundColor Green
