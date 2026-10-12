# One build, two stores: the live app (Windows + Linux depots) and the
# Windows-only playtest app get byte-identical content from a single snapshot.
param(
    [switch]$PackageOnly,
    [switch]$SkipTests,
    [string]$Branch = '',
    [string]$WslDistribution = 'Ubuntu'
)
& (Join-Path $PSScriptRoot 'release-steam.ps1') -Target all -Platform Both @PSBoundParameters
