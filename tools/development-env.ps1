# Dot-source once per ordinary Cargo shell: . .\tools\development-env.ps1
$BuildLocalFile = Join-Path $PSScriptRoot 'release.local.psd1'
if (Test-Path -LiteralPath $BuildLocalFile) {
    $BuildLocal = Import-PowerShellDataFile -LiteralPath $BuildLocalFile
    if (-not $env:STEAM_SDK_LOCATION -and $BuildLocal.ContainsKey('SteamSdkLocation')) {
        $env:STEAM_SDK_LOCATION = $BuildLocal.SteamSdkLocation
    }
    Remove-Variable BuildLocal
}
Remove-Variable BuildLocalFile
if (-not $env:STEAM_SDK_LOCATION) { throw 'Set STEAM_SDK_LOCATION or local SteamSdkLocation before running Cargo.' }
