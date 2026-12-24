function Get-CertHash($Certificate) {
    $sha256 = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($sha256.ComputeHash($Certificate.RawData)).Replace('-', '') }
    finally { $sha256.Dispose() }
}

function Get-ReleaseSignTool {
    $tool = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin/10.0.26100.0/x64/signtool.exe'
    if (!(Test-Path -PathType Leaf -LiteralPath $tool)) { throw 'The pinned SignTool is absent.' }
    $tool
}

function Get-WindowsSigner {
    $tool = Get-ReleaseSignTool
    $hash = $env:WINDOWS_SIGNER_SHA256
    if ($hash -notmatch '^[a-fA-F0-9]{64}$') { throw 'Set WINDOWS_SIGNER_SHA256 to the expected signing certificate hash.' }
    $cert = @(Get-ChildItem Cert:/CurrentUser/My -CodeSigningCert | Where-Object {
        $_.HasPrivateKey -and (Get-CertHash $_) -eq $hash
    })
    if ($cert.Count -ne 1) { throw 'Expected one matching Authenticode signing certificate.' }
    @{ Tool = $tool; Thumbprint = $cert[0].Thumbprint; Hash = $hash }
}

function Sign-ReleaseFile([string] $File, [hashtable] $Signer) {
    $signature = Get-AuthenticodeSignature -LiteralPath $File
    if ($signature.Status -ne 'NotSigned') { throw "Expected unsigned input: $(Split-Path -Leaf $File)." }
    & $Signer.Tool sign /sha1 $Signer.Thumbprint /fd SHA256 /tr http://time.certum.pl /td SHA256 $File | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Signing failed: $(Split-Path -Leaf $File)." }
    Confirm-ReleaseSignature $File $Signer.Hash
}

function Confirm-ReleaseSignature([string] $File, [string] $SignerHash) {
    $signature = Get-AuthenticodeSignature -LiteralPath $File
    & (Get-ReleaseSignTool) verify /pa /all /tw $File | Out-Null
    if ($LASTEXITCODE -ne 0 -or $signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate -or
        (Get-CertHash $signature.SignerCertificate) -ne $SignerHash) {
        throw "Signature verification failed: $(Split-Path -Leaf $File)."
    }
}
