<#
.SYNOPSIS
    Prunes overlapping global skills (by adding `disable-model-invocation: true`)
    and removes stale uninstalled skill references (`superpowers`, `lean-craft`)
    from global `~/.gemini/GEMINI.md`.

.DESCRIPTION
    Dry-run by default. Pass `-Apply` to perform edits with timestamped backups,
    or `-Revert` to remove `disable-model-invocation: true` added by this script.
    Targets only overlapping global skill folders under:
      - $HOME\.smart-tauri-hub\skills (AirLock global_skills_dir)
      - $env:AIRLOCK_DATA_DIR\skills (when set)
      - airlock-data\skills (portable mode, if present)
      - $HOME\.gemini\skills
      - $HOME\.agents\skills
      - $HOME\.claude\skills

.EXAMPLE
    .\scripts\prune-global-skills.ps1
    .\scripts\prune-global-skills.ps1 -Apply
    .\scripts\prune-global-skills.ps1 -Revert
#>
[CmdletBinding()]
param(
    [switch]$Apply,
    [switch]$Revert
)

$ErrorActionPreference = 'Stop'

if ($Apply -and $Revert) {
    throw "Specify either -Apply or -Revert, not both."
}

$TargetSkills = @(
    'banner-design',
    'brand',
    'design',
    'design-system',
    'frontend-design',
    'slides',
    'caveman',
    'caveman-commit',
    'caveman-compress',
    'caveman-help',
    'caveman-learn',
    'caveman-review',
    'megacave',
    'ultracave',
    'ponytail-help',
    'ponytail-debt',
    'ponytail-gain'
)

$SkillRoots = @(
    (Join-Path $HOME '.smart-tauri-hub\skills'),
    (Join-Path $HOME '.gemini\skills'),
    (Join-Path $HOME '.agents\skills'),
    (Join-Path $HOME '.claude\skills')
)
if ($env:AIRLOCK_DATA_DIR -and $env:AIRLOCK_DATA_DIR.Trim()) {
    $SkillRoots = @((Join-Path $env:AIRLOCK_DATA_DIR.Trim() 'skills')) + $SkillRoots
}
$PortableCandidates = @(
    (Join-Path $PSScriptRoot '..\airlock-data\skills'),
    (Join-Path $PSScriptRoot '..\src-tauri\target\release\airlock-data\skills')
)
foreach ($cand in $PortableCandidates) {
    if (Test-Path $cand) {
        $SkillRoots += (Resolve-Path -LiteralPath $cand).Path
    }
}
$SkillRoots = $SkillRoots | Select-Object -Unique

$Mode = if ($Revert) { 'REVERT' } elseif ($Apply) { 'APPLY' } else { 'DRY-RUN' }
Write-Host "=== AirLock Global Skill Pruning ($Mode) ===" -ForegroundColor Cyan

$matchedCount = 0
$changedCount = 0

foreach ($root in $SkillRoots) {
    if (-not (Test-Path $root)) { continue }
    foreach ($skill in $TargetSkills) {
        $skillMd = Join-Path (Join-Path $root $skill) 'SKILL.md'
        if (-not (Test-Path $skillMd)) { continue }
        $matchedCount++
        $raw = Get-Content -LiteralPath $skillMd -Raw -Encoding UTF8

        if ($Revert) {
            if ($raw -match '(?m)^disable-model-invocation:\s*true\r?\n') {
                $updated = [regex]::Replace($raw, '(?m)^disable-model-invocation:\s*true\r?\n', '')
                Set-Content -LiteralPath $skillMd -Value $updated -Encoding UTF8 -NoNewline
                $changedCount++
                Write-Host "[REVERTED] $skillMd" -ForegroundColor Yellow
            }
            continue
        }

        if ($raw -match '(?m)^disable-model-invocation:\s*true\b') {
            Write-Host "[OK/ALREADY] $skillMd" -ForegroundColor DarkGray
            continue
        }

        if ($raw -notmatch '^---\r?\n') {
            Write-Warning "[SKIP/NO-FRONTMATTER] $skillMd"
            continue
        }

        if ($Apply) {
            $updated = [regex]::Replace($raw, '^---(\r?\n)', "---`$1disable-model-invocation: true`$1", 1)
            Set-Content -LiteralPath $skillMd -Value $updated -Encoding UTF8 -NoNewline
            $changedCount++
            Write-Host "[MARKED] $skillMd" -ForegroundColor Green
        } else {
            Write-Host "[WOULD MARK] $skillMd" -ForegroundColor Cyan
        }
    }
}

$GlobalGemini = Join-Path $HOME '.gemini\GEMINI.md'
if (Test-Path $GlobalGemini) {
    $lines = Get-Content -LiteralPath $GlobalGemini -Encoding UTF8
    $staleLines = $lines | Where-Object { $_ -match '(?i)\b(superpowers|lean-craft)\b' }
    if ($staleLines.Count -gt 0) {
        if ($Apply) {
            $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
            $bak = "$GlobalGemini.$stamp.bak"
            Copy-Item -LiteralPath $GlobalGemini -Destination $bak -Force
            $cleaned = $lines | Where-Object { $_ -notmatch '(?i)\b(superpowers|lean-craft)\b' }
            Set-Content -LiteralPath $GlobalGemini -Value $cleaned -Encoding UTF8
            Write-Host "[CLEANED] $GlobalGemini (removed $($staleLines.Count) stale line(s); backup: $bak)" -ForegroundColor Green
        } elseif (-not $Revert) {
            Write-Host "[WOULD CLEAN] $GlobalGemini ($($staleLines.Count) stale superpowers/lean-craft line(s))" -ForegroundColor Cyan
        }
    } else {
        Write-Host "[OK] $GlobalGemini has no stale superpowers/lean-craft references." -ForegroundColor DarkGray
    }
}

Write-Host "Summary: matched=$matchedCount, changed=$changedCount (mode=$Mode)" -ForegroundColor Cyan
if (-not $Apply -and -not $Revert) {
    Write-Host "Re-run with -Apply to write changes, or -Revert to undo." -ForegroundColor DarkGray
}
