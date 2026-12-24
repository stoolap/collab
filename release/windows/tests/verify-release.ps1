# Check the release verifier without a real installer or signing key.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../updater-config.ps1"
$temp = [IO.Directory]::CreateDirectory((Join-Path ([IO.Path]::GetTempPath()) "collab-verify-test-$([IO.Path]::GetRandomFileName())"))
$old = $env:WINDOWS_SIGNER_SHA256
$env:WINDOWS_SIGNER_SHA256 = 'A' * 64
try {
    $fixture = [Convert]::FromBase64String((Get-Content -Raw -LiteralPath "$PSScriptRoot/../fixture.exe.b64"))
    foreach ($case in @(
        @{ Arch = 'x64'; Target = 'x86_64-pc-windows-msvc'; Error = 'Signature verification failed' }
        @{ Arch = 'arm64'; Target = 'aarch64-pc-windows-msvc'; Error = 'Wrong PE architecture' }
    )) {
        $dir = $temp.CreateSubdirectory($case.Target)
        [IO.File]::WriteAllBytes((Join-Path $dir.FullName 'collab.exe'), $fixture)
        $failure = $null
        try {
            & "$PSScriptRoot/../../verify-windows.ps1" -InputDirectory $temp.FullName -Version '0.9.0' -Arch $case.Arch
        } catch {
            $failure = $_
        }
        if (!$failure -or $failure.Exception.Message -notlike "$($case.Error):*") {
            throw "Expected refusal '$($case.Error)'; got '$failure'."
        }
    }
    Write-Host 'Windows release verification rejected an unsigned CLI and a CLI for the wrong architecture.'

    $config = Join-Path $temp.FullName 'updater.json'
    $app = Join-Path $temp.FullName 'sample app.exe'
    $key = 'fixture-update-key'
    $url = 'https://example.invalid/latest.json'
    [IO.File]::WriteAllText($config, '{"plugins":{"updater":{"pubkey":"' + $key + '","endpoints":["' + $url + '"]}}}')
    [IO.File]::WriteAllText($app, "MZ`0$key`0$url")
    Assert-ReleaseUpdaterConfig $app $config
    foreach ($value in $key, $url) {
        [IO.File]::WriteAllText($app, "MZ`0$value")
        $failure = $null
        try { Assert-ReleaseUpdaterConfig $app $config } catch { $failure = $_ }
        if (!$failure -or $failure.Exception.Message -ne 'The installer does not contain the release updater configuration.') {
            throw "Expected the configuration check to refuse a binary with only '$value'; got '$failure'."
        }
    }
    Write-Host 'Windows release verification requires both the updater key and endpoint in the binary.'
} finally {
    $env:WINDOWS_SIGNER_SHA256 = $old
    $temp.Delete($true)
}
