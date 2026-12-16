<#
Runs one delegated task with Grok inside Cursor (cursor-agent), never the standalone Grok CLI.

Task brief:  .delegate/tasks/<Name>.md
Report:      .delegate/reports/<Name>.md   (written by Grok)
Raw log:     .delegate/logs/<Name>-<time>.log (git-ignored)

Usage:
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\grok.ps1 -Name 0001-build-prototypes
  ... -ReadOnly            # ask mode: no file edits, no shell; the answer is in the log
  ... -Model grok-4.7-xhigh-fast
  ... -AllowDirty          # run even if the working tree has unaccepted changes

Baseline: the git index holds the last accepted state. Before a run every change must be
staged, so after the run "git status" / "git diff" show exactly what Grok changed.
#>
param(
    [Parameter(Mandatory = $true)][string]$Name,
    [string]$Model = 'grok-4.7-high-fast',
    [switch]$ReadOnly,
    [switch]$AllowDirty
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$OutputEncoding = [Text.Encoding]::UTF8

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Resolve Cursor's agent explicitly. The bare "agent" command on this machine is the standalone Grok CLI.
$cursorAgent = Join-Path $env:LOCALAPPDATA 'cursor-agent\cursor-agent.ps1'
if (-not (Test-Path $cursorAgent)) {
    $cmd = Get-Command cursor-agent -ErrorAction SilentlyContinue
    if (-not $cmd) { throw 'cursor-agent not found. Install the Cursor CLI first.' }
    $cursorAgent = $cmd.Source
}

$taskRel = ".delegate/tasks/$Name.md"
$reportRel = ".delegate/reports/$Name.md"
if (-not (Test-Path $taskRel)) { throw "Task brief not found: $taskRel" }

# Every change must be accepted (staged) before Grok starts, or the review diff gets mixed up.
$dirty = @(git status --porcelain | Where-Object { $_ -notmatch '^[MADRC] ' })
if ($dirty.Count -gt 0 -and -not $AllowDirty) {
    Write-Output 'Working tree has unstaged or untracked changes. Stage (accept) or discard them first, or pass -AllowDirty:'
    $dirty | ForEach-Object { Write-Output "  $_" }
    exit 2
}

New-Item -ItemType Directory -Force '.delegate/logs', '.delegate/reports', '.delegate/tmp' | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$log = ".delegate/logs/$Name-$stamp.log"
$baseTree = (git write-tree).Trim()

# Keep the prompt free of double quotes: Windows PowerShell 5.1 mangles them when passing args to node.
if ($ReadOnly) {
    $prompt = "Read .delegate/RULES.md first. Then answer the question in $taskRel. This is read-only: do not create or modify any file and do not run commands. Put the whole answer in your final message."
    $modeArgs = @('--mode', 'ask')
} else {
    $prompt = "Read .delegate/RULES.md first and follow it strictly. Then do the task in $taskRel. When you finish or stop, write your report to $reportRel in the format RULES.md gives."
    $modeArgs = @('--force')
}

$cliArgs = @('-p', '--model', $Model, '--trust', '--workspace', $root, '--output-format', 'text') + $modeArgs + @($prompt)

Write-Output "[grok] task=$Name model=$Model readonly=$ReadOnly base-tree=$baseTree"
Write-Output "[grok] log=$log"
$sw = [Diagnostics.Stopwatch]::StartNew()
# In Windows PowerShell 5.1, redirected stderr lines become error records; do not let them abort the run.
$ErrorActionPreference = 'Continue'
& $cursorAgent @cliArgs 2>&1 | ForEach-Object { "$_" } | Out-File -FilePath $log -Encoding utf8
$code = $LASTEXITCODE
$sw.Stop()

Write-Output ("[grok] exit={0} elapsed={1:N0}s" -f $code, $sw.Elapsed.TotalSeconds)
if (-not $ReadOnly) {
    Write-Output ("[grok] report: {0}" -f $(if (Test-Path $reportRel) { $reportRel } else { 'MISSING' }))
}
Write-Output '[grok] changes since base (git status --short):'
git status --short --untracked-files=all | Where-Object { $_ -notmatch '^[MADRC] ' } | ForEach-Object { "  $_" }
Write-Output '[grok] last lines of log:'
Get-Content $log -Tail 15 -Encoding utf8 | ForEach-Object { "  $_" }
exit $code
