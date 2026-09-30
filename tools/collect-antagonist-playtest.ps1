<#
Copy one finished antagonist run into a uniquely named zip for sharing.
Run this after leaving the game, before starting another run of that antagonist:
  .\tools\collect-antagonist-playtest.ps1 -Antagonist Spy -SaveSlot 'Chemist 8' -Notes 'First-time solo run; alarm was unclear'

The game writes one current log per antagonist, as cultlog.txt already does.
This script snapshots it so later runs and friends' reports stay separate.
Saves and account/network logs are not included.
#>
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('Cult', 'Spy', 'Blob', 'Ai', 'Changeling')]
    [string]$Antagonist,
    [string]$SaveSlot = '',
    [string]$Notes = '',
    [switch]$IncludeUtilityAi,
    [string]$OutputDirectory = ''
)

$ErrorActionPreference = 'Stop'
$names = @{
    Cult = 'cultlog.txt'
    Spy = 'spylog.txt'
    Blob = 'bloblog.txt'
    Ai = 'rogueailog.txt'
    Changeling = 'changelinglog.txt'
}
# Returns @{ Slot; Session } from a log's first line, or $null for an older
# header without them.
function Read-LogHeader([string]$path) {
    $line = Get-Content -LiteralPath $path -TotalCount 1
    if ($line -notmatch '\|\s*slot=(.*?)\s*(\|\s*session=(\d+)\s*)?===') { return $null }
    @{ Slot = $Matches[1].Trim(); Session = $Matches[3] }
}
$dataRoot = if ($env:CHEMGAME_DATA_ROOT) {
    $env:CHEMGAME_DATA_ROOT
} else {
    Join-Path $env:LOCALAPPDATA 'ChemGame'
}
$source = Join-Path $dataRoot $names[$Antagonist]
if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
    throw "No $Antagonist log at $source. Run an updated game build with that antagonist first."
}

# Logs name the save they actually recorded. Check it before creating an
# archive so notes from one run cannot be attached to another. Cult logs from
# older builds carry no slot and are taken as-is.
$header = Read-LogHeader $source
if (-not $header -and $Antagonist -ne 'Cult') {
    throw "$Antagonist log has no readable save slot in its header: $source"
}
if ($header) {
    if ($SaveSlot -and $SaveSlot -ne $header.Slot) {
        throw "Requested save slot '$SaveSlot' does not match the $Antagonist log's slot '$($header.Slot)'. Collect the correct run before starting another."
    }
    if (-not $SaveSlot) { $SaveSlot = $header.Slot }
}

$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$destinationRoot = if ($OutputDirectory) {
    $OutputDirectory
} else {
    Join-Path $repoRoot 'target\antag-playtests'
}
New-Item -ItemType Directory -Force -Path $destinationRoot | Out-Null
$stamp = (Get-Date).ToUniversalTime().ToString('yyyyMMdd-HHmmss')
$shortId = [guid]::NewGuid().ToString('N').Substring(0, 6)
$runName = "$stamp-$($Antagonist.ToLowerInvariant())-$shortId"
$runDirectory = Join-Path $destinationRoot $runName
New-Item -ItemType Directory -Path $runDirectory | Out-Null
Copy-Item -LiteralPath $source -Destination (Join-Path $runDirectory $names[$Antagonist])
# Every other antagonist log and the roster log written by the same game
# session for the same slot: simultaneous arcs are one run. A matching slot
# alone is not enough, since an earlier session's log may still be on disk.
$companions = @()
if ($header -and $header.Session) {
    foreach ($name in @($names.Values) + 'rosterlog.txt') {
        if ($name -eq $names[$Antagonist]) { continue }
        $path = Join-Path $dataRoot $name
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { continue }
        $other = Read-LogHeader $path
        if ($other -and $other.Slot -eq $header.Slot -and $other.Session -eq $header.Session) {
            Copy-Item -LiteralPath $path -Destination (Join-Path $runDirectory $name)
            $companions += $name
        }
    }
}
if ($IncludeUtilityAi) {
    $utilityLog = Join-Path $dataRoot 'ailog.txt'
    if (Test-Path -LiteralPath $utilityLog -PathType Leaf) {
        Copy-Item -LiteralPath $utilityLog -Destination (Join-Path $runDirectory 'ailog.txt')
    }
}
$commit = (& git -C $repoRoot rev-parse --short HEAD 2>$null)
if (-not $commit) { $commit = 'unknown' }
$sourceHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
$manifest = @(
    "Antagonist: $Antagonist"
    "Captured UTC: $((Get-Date).ToUniversalTime().ToString('o'))"
    "Save slot: $SaveSlot"
    "Build commit: $commit"
    "Log SHA256: $sourceHash"
    "Session: $(if ($header) { $header.Session } else { 'unknown' })"
    "Same-session logs: $(if ($companions) { $companions -join ', ' } else { 'none' })"
    "Notes: $Notes"
    'Saves and account/network logs were not collected.'
)
$manifest | Set-Content -LiteralPath (Join-Path $runDirectory 'manifest.txt') -Encoding UTF8
$zip = Join-Path $destinationRoot "$runName.zip"
Compress-Archive -LiteralPath $runDirectory -DestinationPath $zip
Write-Output $zip
