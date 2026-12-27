# Verify the signed installer and its installed files on a disposable runner.
param(
    [Parameter(Mandatory)][string]$InputDirectory,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Arch
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../desktop/package/windows-authenticode.ps1"
. "$PSScriptRoot/windows/updater-config.ps1"
$fingerprint = $env:WINDOWS_SIGNER_SHA256
if ($fingerprint -notmatch '^[0-9A-Fa-f]{64}$') {
    throw 'Set WINDOWS_SIGNER_SHA256 to the approved Authenticode certificate SHA-256 fingerprint.'
}

Add-Type -AssemblyName System.Security
function Assert-Signed([string]$File, [int]$Machine = 0) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($File))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Not a PE executable: $File." }
        $reader.BaseStream.Position = 0x3c
        $header = $reader.ReadUInt32()
        $reader.BaseStream.Position = $header
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Invalid PE header: $File." }
        $actual = $reader.ReadUInt16()
        if ($Machine -and $actual -ne $Machine) { throw "Wrong PE architecture: $File." }
        $signature = Get-AuthenticodeSignature -LiteralPath $File
        if ($signature.SignatureType -ne 'Authenticode' -or $signature.Status -ne 'Valid' -or
            !$signature.TimeStamperCertificate -or (Get-CertHash $signature.SignerCertificate) -ne $fingerprint) {
            throw "Signature verification failed: $File."
        }
        $reader.BaseStream.Position = $header + 24
        $directories = switch ($reader.ReadUInt16()) {
            0x10b { 96 }
            0x20b { 112 }
            default { throw "Unknown PE optional header: $File." }
        }
        # The certificate table is data directory 4. Its address is a file offset.
        $reader.BaseStream.Position = $header + 24 + $directories + 32
        $address = $reader.ReadUInt32()
        $size = $reader.ReadUInt32()
        $reader.BaseStream.Position = $address
        $length = $reader.ReadUInt32()
        if (!$address -or $length -lt 8 -or $length -gt $size -or $length -gt 1MB -or
            $reader.ReadUInt16() -ne 0x200 -or $reader.ReadUInt16() -ne 2) {
            throw "Invalid Authenticode certificate table: $File."
        }
        $cms = [Security.Cryptography.Pkcs.SignedCms]::new()
        $cms.Decode($reader.ReadBytes($length - 8))
        if ($cms.SignerInfos.Count -ne 1 -or
            !($cms.SignerInfos[0].UnsignedAttributes | Where-Object { $_.Oid.Value -eq '1.3.6.1.4.1.311.3.3.1' })) {
            throw "Expected an RFC 3161 timestamp: $File."
        }
    } finally {
        $reader.Dispose()
    }
}

$inputRoot = (Resolve-Path -LiteralPath $InputDirectory).ProviderPath
$target, $machine = if ($Arch -eq 'x64') { 'x86_64-pc-windows-msvc', 0x8664 } else { 'aarch64-pc-windows-msvc', 0xaa64 }
$dist = Join-Path $inputRoot $target
Assert-Signed (Join-Path $dist 'collab.exe') $machine
$installer = Join-Path $inputRoot "$Arch-setup.exe"
Assert-Signed $installer
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo($installer)
$product = "$($info.ProductMajorPart).$($info.ProductMinorPart).$($info.ProductBuildPart).$($info.ProductPrivatePart)"
if ($product -ne "$Version.0") { throw "The installer product version is $product, not $Version.0." }
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Run the silent installation only on a disposable GitHub-hosted runner.'
}
# NSIS can use an x86 stub on ARM64. Check the two native binaries after installation.
$work = [IO.Directory]::CreateDirectory((Join-Path ([IO.Path]::GetTempPath()) "collab-verify-$([IO.Path]::GetRandomFileName())"))
try {
    $result = Start-Process -FilePath $installer -ArgumentList "/S /D=$($work.FullName)" -PassThru -Wait
    if ($result.ExitCode -ne 0) { throw "Silent installation failed: $($result.ExitCode)." }
    $app = Join-Path $work.FullName 'collab-desktop.exe'
    Assert-Signed $app $machine
    Assert-Signed (Join-Path $work.FullName 'bin/collab.exe') $machine
    Assert-Signed (Join-Path $work.FullName 'uninstall.exe')
    $licenses = Join-Path $work.FullName 'rust-licenses.txt'
    if (!(Test-Path -PathType Leaf -LiteralPath $licenses) -or !(Get-Item -LiteralPath $licenses).Length) {
        throw 'The installer did not install the desktop Rust licence file.'
    }
    Assert-ReleaseUpdaterConfig $app "$PSScriptRoot/../desktop/updater.conf.json"
} finally {
    $work.Delete($true)
}
$destination = (New-Item -ItemType Directory -Path desktop-assets).FullName
Copy-Item -LiteralPath $installer -Destination "$destination/Collab_${Version}_${Arch}-setup.exe"
$members = 'collab.exe', 'web-licenses.txt', 'rust-licenses.txt' | ForEach-Object { Join-Path $dist $_ }
Compress-Archive -LiteralPath $members -DestinationPath "collab-$target.zip"
