$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/simplysign.ps1"
Assert-SimplySignRunner

$clientPath = Get-SimplySignPath
Get-Process -Name SimplySignDesktop -ErrorAction SilentlyContinue | Where-Object Path -eq $clientPath |
    Stop-Process -PassThru | Wait-Process -Timeout 10

$deadline = [Diagnostics.Stopwatch]::StartNew()
do {
    if (@(Get-PrivateCodeSigningCertificates).Count -eq 0) { return }
    Start-Sleep -Seconds 1
} while ($deadline.Elapsed.TotalSeconds -lt 10)
throw 'A code-signing key is still available after SimplySign exit.'
