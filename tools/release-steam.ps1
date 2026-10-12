param(
    [switch]$PackageOnly,
    [switch]$SkipTests,
    [ValidateSet('Both', 'Windows', 'Linux')][string]$Platform = 'Both',
    # 'all' builds once, then uploads that same content to the live app (every
    # selected platform) and the Windows-only playtest app.
    [ValidateSet('release', 'playtest', 'all')][string]$Target = 'release',
    # Overrides the target's SetLive branch. '-' uploads without assigning the
    # build to any branch. 'default' is refused: Steam rejects the commit.
    [string]$Branch = '',
    [string]$WslDistribution = 'Ubuntu'
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Invoke-Checked([string]$Program) {
    & $Program @args
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with code $LASTEXITCODE" }
}
function Assert-UnlinkedPath([string]$Path) {
    $ItemPath = [IO.Path]::GetFullPath($Path)
    while ($ItemPath) {
        if (Test-Path -LiteralPath $ItemPath) {
            $Item = Get-Item -LiteralPath $ItemPath -Force
            if (($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Release path traverses a link or junction: $ItemPath"
            }
        }
        $ItemPath = [IO.Path]::GetDirectoryName($ItemPath)
    }
}
function Convert-WslPath([string]$Path) {
    $Result = & wsl.exe -d $WslDistribution -u $BuildUser --exec wslpath -a -u $Path
    if ($LASTEXITCODE -ne 0) { throw 'WSL path conversion failed' }
    return ($Result | Out-String).Trim()
}
function Invoke-Linux([string]$Operation) {
    Invoke-Checked wsl.exe -d $WslDistribution -u $BuildUser --exec env XDG_RUNTIME_DIR=/run/user/$BuildUid python3 $LinuxHelper $Operation $LinuxSource $LinuxRun $LinuxSdk @args
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$Local = @{}
$LocalFile = Join-Path $PSScriptRoot 'release.local.psd1'
if (Test-Path -LiteralPath $LocalFile) { $Local = Import-PowerShellDataFile -LiteralPath $LocalFile }
$Python = if ($Local.ContainsKey('Python')) { $Local.Python } else { 'python' }
$Sdk = if ($env:STEAM_SDK_LOCATION) { $env:STEAM_SDK_LOCATION } elseif ($Local.ContainsKey('SteamSdkLocation')) { $Local.SteamSdkLocation } else { '' }
$LinuxDepot = if ($env:CHEMGAME_LINUX_DEPOT_ID) { $env:CHEMGAME_LINUX_DEPOT_ID } elseif ($Local.ContainsKey('LinuxDepotId')) { [string]$Local.LinuxDepotId } else { '' }
$Selected = if ($Platform -eq 'Both') { @('Windows', 'Linux') } else { @($Platform) }
$WithLinux = $Selected -contains 'Linux'
$PreviousLocation = Get-Location
$SavedEnvironment = @{}
foreach ($Name in @('STEAM_SDK_LOCATION', 'CARGO_TARGET_DIR', 'WSLENV', 'CHEMGAME_ASSET_KEY', 'CHEMGAME_DATA_ROOT')) { $SavedEnvironment[$Name] = [Environment]::GetEnvironmentVariable($Name, 'Process') }
$Lock = $null
$RunRoot = $null
try {
    . (Join-Path $PSScriptRoot 'asset-key.ps1')
    # Validate every selected prerequisite before spending time building either depot.
    if ($env:CHEMGAME_ASSET_KEY -notmatch '^[0-9A-Fa-f]{64}$') { throw 'Set CHEMGAME_ASSET_KEY to a stable 64-character hexadecimal key in this process environment.' }
    if (-not $Sdk -or -not (Test-Path -LiteralPath $Sdk -PathType Container)) { throw 'Set STEAM_SDK_LOCATION or SteamSdkLocation in tools/release.local.psd1.' }
    Invoke-Checked $Python -c 'import sys; assert sys.version_info >= (3, 10), "Python 3.10 or later required"'
    $Config = Get-Content -LiteralPath (Join-Path $RepoRoot 'release/linux-build.json') -Raw | ConvertFrom-Json
    # Reserved IDs come from the selected target, so a playtest upload cannot be
    # validated against the parent game's numbers (or vice versa). Resolved from
    # the repository copy: the frozen snapshot does not exist yet at this point.
    $BranchArgs = if ($Branch) { @('--branch', $Branch) } else { @() }
    # The playtest app has one Windows depot only; a Linux playtest depot has
    # never been configured, so refuse rather than upload Linux content to it.
    if ($Target -eq 'playtest' -and $WithLinux) {
        throw 'The playtest target is Windows-only. Use -Target playtest -Platform Windows.'
    }
    if ($Target -eq 'all' -and $Selected -notcontains 'Windows') {
        throw 'The playtest app is Windows-only, so -Target all needs -Platform Both or Windows.'
    }
    $Targets = if ($Target -eq 'all') { @('release', 'playtest') } else { @($Target) }
    $Uploads = foreach ($Name in $Targets) {
        $TargetIds = (& $Python (Join-Path $RepoRoot 'tools/release_support.py') target-ids $Name @BranchArgs | Out-String).Trim() -split '\s+'
        if ($LASTEXITCODE -ne 0 -or $TargetIds.Count -ne 3) { throw "Could not resolve target '$Name'" }
        $Platforms = if ($Name -eq 'playtest') { @('Windows') } else { $Selected }
        if (-not $PackageOnly -and $Platforms -contains 'Linux' -and ($LinuxDepot -notmatch '^[1-9][0-9]*$' -or $LinuxDepot -in @($TargetIds[0], $TargetIds[1]))) {
            throw 'Configure the real Linux depot ID in CHEMGAME_LINUX_DEPOT_ID or local LinuxDepotId. PackageOnly does not need a depot ID.'
        }
        [pscustomobject]@{ Target = $Name; App = $TargetIds[0]; Branch = $(if ($TargetIds[2] -eq '-') { '' } else { $TargetIds[2] }); Platforms = $Platforms }
    }
    $env:STEAM_SDK_LOCATION = $Sdk
    if ($Selected -contains 'Windows') {
        $Version = (& rustc --version | Out-String).Trim()
        if ($LASTEXITCODE -ne 0 -or -not $Version.StartsWith("rustc $($Config.rust) ")) { throw "Windows requires Rust $($Config.rust); found $Version" }
        foreach ($Program in @('cargo', 'cmake')) { if (-not (Get-Command $Program -ErrorAction SilentlyContinue)) { throw "Missing Windows prerequisite: $Program" } }
        if (-not (Test-Path -LiteralPath (Join-Path $Sdk 'redistributable_bin/win64/steam_api64.dll'))) { throw 'Windows Steam library missing' }
    }
    $SteamCmd = $null
    if (-not $PackageOnly -and -not $WithLinux) {
        $SteamCmd = if ($env:STEAMCMD_PATH) { $env:STEAMCMD_PATH } else { Join-Path $Sdk 'tools/ContentBuilder/builder/steamcmd.exe' }
        if (-not (Test-Path -LiteralPath $SteamCmd -PathType Leaf)) { throw 'Windows SteamCMD is missing; set STEAMCMD_PATH.' }
    }
    $SteamRoot = Join-Path $RepoRoot 'target/steam'
    Assert-UnlinkedPath $SteamRoot
    [IO.Directory]::CreateDirectory($SteamRoot) | Out-Null
    $LockPath = Join-Path $SteamRoot 'release.lock'
    Assert-UnlinkedPath $LockPath
    $Lock = [IO.File]::Open($LockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    $RunId = (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 10)
    $RunRoot = Join-Path $SteamRoot "runs/$RunId"
    $Source = Join-Path $RunRoot 'source'
    $Support = Join-Path $RepoRoot 'tools/release_support.py'
    if ($WithLinux) {
        $BuildUser = $Config.wsl_user
        if ($BuildUser -notmatch '^[a-z_][a-z0-9_-]*$') { throw 'Invalid WSL build user' }
        $BuildUid = (& wsl.exe -d $WslDistribution -u $BuildUser --exec id -u | Out-String).Trim()
        if ($LASTEXITCODE -ne 0 -or $BuildUid -notmatch '^[1-9][0-9]*$') { throw 'Ubuntu/rootless build user unavailable; run tools/setup-linux-build.sh first.' }
        $LinuxHome = (& wsl.exe -d $WslDistribution -u $BuildUser --exec printenv HOME | Out-String).Trim()
        if ($LASTEXITCODE -ne 0 -or -not $LinuxHome.StartsWith('/') -or $LinuxHome.StartsWith('/mnt/')) { throw 'Linux build home must be on the WSL Linux filesystem' }
        $LinuxRun = "$LinuxHome/.local/share/chemgame-release/runs/$RunId"
        $LinuxSource = Convert-WslPath $RepoRoot
        $LinuxSdk = Convert-WslPath $Sdk
        $LinuxHelper = "$LinuxSource/tools/linux-release.py"
        Invoke-Linux preflight
        # WSLENV exports the process value without placing it in wsl.exe arguments.
        $env:WSLENV = (($env:WSLENV -split ':' | Where-Object { $_ -and $_ -notmatch '^CHEMGAME_ASSET_KEY(/|$)' }) + @('CHEMGAME_ASSET_KEY/u')) -join ':'
    }
    Invoke-Checked $Python $Support snapshot $RepoRoot $Source
    # From here on all code/tooling and assets are taken from the frozen inputs.
    $Support = Join-Path $Source 'tools/release_support.py'
    $Snapshot = Get-Content -LiteralPath (Join-Path $RunRoot 'snapshot.json') -Raw | ConvertFrom-Json
    Set-Location $Source
    Invoke-Checked $Python $Support verify-audio $Source
    $StageFlags = @()
    if ($SkipTests) { $StageFlags += '--skip-tests' }
    if ($WithLinux) {
        $HostRun = Convert-WslPath $RunRoot
        $LinuxSource = "$HostRun/source"
        $LinuxHelper = "$LinuxSource/tools/linux-release.py"
        Invoke-Linux import --host-run $HostRun
        $LinuxSource = "$LinuxRun/source"
        $LinuxHelper = "$LinuxSource/tools/linux-release.py"
        Invoke-Linux setup
    }
    if ($Selected -contains 'Windows') {
        $env:CARGO_TARGET_DIR = Join-Path $RepoRoot 'target/steam-cache/windows'
        $env:CHEMGAME_DATA_ROOT = Join-Path $RunRoot 'test-data'
        Assert-UnlinkedPath $env:CARGO_TARGET_DIR
        if (-not $SkipTests) { Invoke-Checked cargo test --workspace --locked }
        Invoke-Checked cargo build --locked --release --bin chemgame --bin pack-assets --features packed-assets
        $Binaries = Join-Path $env:CARGO_TARGET_DIR 'release'
        Invoke-Checked (Join-Path $Binaries 'pack-assets.exe') --output (Join-Path $RunRoot 'packs')
        Invoke-Checked $Python $Support stage $Source (Join-Path $RunRoot 'packs') $Binaries Windows (Join-Path $RunRoot 'windows-content') @StageFlags
    }
    if ($WithLinux) {
        if ($Selected -contains 'Windows') { Invoke-Linux packages --host-run $HostRun }
        Invoke-Linux build @StageFlags
    }
    foreach ($SelectedPlatform in $Selected) {
        if ($SelectedPlatform -eq 'Windows') { Invoke-Checked $Python $Support audit (Join-Path $RunRoot 'windows-content') $Snapshot.snapshot_id }
    }
    if ($PackageOnly) {
        Write-Host "Package-only completed. Snapshot: $($Snapshot.snapshot_id)"
        Write-Host "Windows reports/run: $RunRoot"
        if ($WithLinux) { Write-Host "Linux packages/run: $LinuxRun ($WslDistribution)" }
    } else {
        $SteamUser = $env:STEAM_USERNAME
        if (-not $SteamUser) { $SteamUser = Read-Host 'Steam build account username' }
        if ([string]::IsNullOrWhiteSpace($SteamUser) -or $SteamUser.StartsWith('+')) { throw 'A valid Steam build username is required' }
        # Each upload rewrites the run's app_build.vdf and upload-result.json;
        # the Steam build ID of every upload is printed as it is confirmed.
        foreach ($Upload in $Uploads) {
            $BranchText = if ($Upload.Branch) { "branch '$($Upload.Branch)'" } else { 'no branch (set it live in Steamworks afterwards)' }
            Write-Host "Uploading $($Upload.Platforms -join ' + ') to app $($Upload.App) ($($Upload.Target)), $BranchText. SteamCMD retains interactive/cached authentication."
            if ($WithLinux) {
                Invoke-Linux upload --platforms ($Upload.Platforms -join ',') --linux-depot $LinuxDepot --user $SteamUser --target $Upload.Target @BranchArgs
            } else {
                Invoke-Checked $Python $Support vdf $RunRoot Windows '' --target $Upload.Target @BranchArgs
                & $SteamCmd +login $SteamUser +run_app_build (Join-Path $RunRoot 'app_build.vdf') +quit
                $SteamExit = $LASTEXITCODE
                Invoke-Checked $Python $Support record-upload $RunRoot $SteamExit --target $Upload.Target @BranchArgs
            }
            if ($Upload.Branch -eq 'candidate') {
                Write-Host "Candidate upload confirmed for app $($Upload.App). Public/default promotion remains manual."
            } elseif ($Upload.Branch) {
                Write-Host "Upload confirmed and set live on '$($Upload.Branch)' for app $($Upload.App)."
            } else {
                Write-Host "Upload confirmed for app $($Upload.App). The build is NOT live yet:"
                Write-Host '  Steamworks -> App Admin -> Builds -> Set Build Live on the branch testers use.'
            }
        }
    }
} catch {
    if ($RunRoot) { Write-Host "Release incomplete. Preserved run for diagnosis: $RunRoot" }
    throw
} finally {
    if ($Lock) { $Lock.Dispose() }
    foreach ($Name in $SavedEnvironment.Keys) { [Environment]::SetEnvironmentVariable($Name, $SavedEnvironment[$Name], 'Process') }
    Set-Location $PreviousLocation
}
