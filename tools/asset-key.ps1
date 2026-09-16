# Dot-source to load the release key into this process. -Save securely prompts for
# a new/existing key and stores a DPAPI-encrypted copy for this Windows user.
param([switch]$Save)
$KeyFile = Join-Path $env:LOCALAPPDATA 'ChemGameBuild/asset-key.dpapi'
if ($Save) {
    $SecureValue = Read-Host 'Release asset key (64 hexadecimal characters; hidden)' -AsSecureString
    $PlainValue = [Net.NetworkCredential]::new('', $SecureValue).Password
    if ($PlainValue -notmatch '^[0-9A-Fa-f]{64}$') { throw 'Expected exactly 64 hexadecimal characters.' }
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($KeyFile)) | Out-Null
    [IO.File]::WriteAllText($KeyFile, (ConvertFrom-SecureString $SecureValue))
    $env:CHEMGAME_ASSET_KEY = $PlainValue
    Remove-Variable PlainValue,SecureValue
} elseif (-not $env:CHEMGAME_ASSET_KEY -and (Test-Path -LiteralPath $KeyFile)) {
    $SecureValue = ConvertTo-SecureString ([IO.File]::ReadAllText($KeyFile))
    $env:CHEMGAME_ASSET_KEY = [Net.NetworkCredential]::new('', $SecureValue).Password
    Remove-Variable SecureValue
}
Remove-Variable KeyFile
