function Assert-SimplySignRunner {
    if ($env:RUNNER_OS -cne 'Windows' -or $env:RUNNER_ARCH -cne 'X64' -or
        $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
        ($env:GITHUB_REF -cne 'refs/heads/main' -and $env:GITHUB_REF -cnotlike 'refs/tags/v*')) {
        throw 'SimplySign requires a GitHub-hosted Windows x64 release or rehearsal runner.'
    }
}

function Get-SimplySignPath {
    Join-Path $env:ProgramFiles 'Certum/SimplySign Desktop/SimplySignDesktop.exe'
}

function Assert-SimplySignFile([string] $Path, [string] $Hash, [string] $Publisher) {
    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Hash) {
        throw 'The pinned SimplySign file hash did not match.'
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne 'Valid' -or (Get-CertHash $signature.SignerCertificate) -ne $Publisher) {
        throw 'The pinned SimplySign publisher did not match.'
    }
}

function Assert-SimplySignClient([string] $Path) {
    Assert-SimplySignFile $Path 'a370819b901318dda6dcc01f3e8734cbbcee215f897363ad19a2f399805d7666' `
        'f622579ba738b384dcdc8db15756e454161e206fca4a2a493fac7a94510bb870'
}

function Get-PrivateCodeSigningCertificates {
    Get-ChildItem Cert:/CurrentUser/My, Cert:/LocalMachine/My -CodeSigningCert | Where-Object HasPrivateKey
}

function Close-SimplySignClient([switch] $Discover) {
    $stopped = @{}
    $path = Get-SimplySignPath
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    for ($wait = 0; ; $wait++) {
        # A client whose path cannot be read is not stopped, but it still counts as running.
        $clients = @(Get-Process -Name SimplySignDesktop -ErrorAction SilentlyContinue |
            Where-Object { $_.SessionId -eq $session -and (!$_.Path -or $_.Path -eq $path) })
        if ($clients.Count -eq 0) { break }
        if ($wait -eq 40) { throw 'The SimplySign client is still running after 10 seconds.' }
        # A client can exit before this call. The next look decides, not this error.
        $verified = @($clients | Where-Object Path)
        $verified | ForEach-Object { $stopped[$_.Id] = $true }
        $verified | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
    # Discovery must prove the stop path before the signing job asks for approval.
    if ($Discover -and $stopped.Count -eq 0) { throw 'Discovery found no verified SimplySign client to stop.' }
    if ($stopped.Count -eq 0) { 'No local SimplySign client was running.' }
    else { "Local SimplySign client processes stopped: $($stopped.Count)." }
}
