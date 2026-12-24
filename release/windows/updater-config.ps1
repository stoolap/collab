function Assert-ReleaseUpdaterConfig([string]$App, [string]$Config) {
    $updater = (Get-Content -Raw -LiteralPath $Config | ConvertFrom-Json).plugins.updater
    $binary = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($App))
    $valid = [bool]$updater.endpoints
    foreach ($value in (@($updater.pubkey) + @($updater.endpoints))) {
        $valid = $valid -and $value -and $binary.Contains($value)
    }
    if (!$valid) {
        throw 'The installer does not contain the release updater configuration.'
    }
}
