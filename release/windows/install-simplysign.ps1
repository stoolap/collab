$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
. "$PSScriptRoot/../../desktop/package/windows-authenticode.ps1"
. "$PSScriptRoot/simplysign.ps1"
Assert-SimplySignRunner

if ($env:CERTUM_ACCOUNT -or $env:CERTUM_TOTP_SEED) { throw 'Do not give secrets to the installer.' }
if (@(Get-PrivateCodeSigningCertificates).Count -ne 0) { throw 'The runner already has a code-signing key.' }
Get-ReleaseSignTool | Out-Null
Build-SimplySignMenu

$client = Get-SimplySignPath
if (Test-Path -LiteralPath $client) { throw 'Expected a runner without SimplySign Desktop.' }
$msi = Join-Path $env:RUNNER_TEMP 'SimplySignDesktop-9.4.4.92-64-bit-en.msi'
try {
    Invoke-WebRequest -UseBasicParsing -TimeoutSec 180 -MaximumRedirection 0 `
        -Uri 'https://files.certum.eu/software/SimplySignDesktop/Windows/9.4.4.92/SimplySignDesktop-9.4.4.92-64-bit-en.msi' -OutFile $msi
    Assert-SimplySignFile $msi '8ec420fc27798b86078b7bd02fe7152097e1b3005bab51820eaca8e57df84da3' `
        '217844c9b60c28b0fc628247ce3dd203527edcb19bd0640fa5ac158bc164c383'
    $setup = Start-Process -FilePath "$env:SystemRoot/System32/msiexec.exe" -Wait -PassThru `
        -ArgumentList "/i `"$msi`" /qn /norestart"
    if ($setup.ExitCode -ne 0) { throw 'SimplySign Desktop setup failed or requires a restart.' }
} finally {
    if (Test-Path -LiteralPath $msi) { Remove-Item -LiteralPath $msi }
}

Assert-SimplySignClient $client
Start-Process -FilePath $client
Start-Sleep -Seconds 3
$window = Get-Process -Name SimplySignDesktop -ErrorAction SilentlyContinue | Where-Object {
    $_.Path -eq $client -and $_.MainWindowHandle -ne [IntPtr]::Zero
}
if (!$window) { Start-Process -FilePath $client }
