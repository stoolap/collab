# Assemble a previously built Tauri NSIS installer. This script does not build Rust
# or use the Tauri updater key. Run in a fresh signing workspace.
param(
    [Parameter(Mandatory = $true)][string] $StageDirectory,
    [Parameter(Mandatory = $true)][string] $Hashes,
    [Parameter(Mandatory = $true)][string] $NsisDirectory
)

$ErrorActionPreference = 'Stop'
$stage = (Get-Item -LiteralPath $StageDirectory).FullName
$nsis = (Get-Item -LiteralPath $NsisDirectory).FullName
$names = @('collab-desktop.exe', 'collab.exe', 'icon.ico', 'notice-icon.png', 'rust-licenses.txt', 'installer.nsi',
    'notices.nsh', 'package-lock.nsh', 'utils.nsh', 'FileAssociation.nsh', 'English.nsh')
$expected = (ConvertFrom-Json -InputObject $Hashes).PSObject.Properties
$entries = @(Get-ChildItem -Force -LiteralPath $stage)
if ($entries.Count -ne $names.Count -or @($expected).Count -ne $names.Count) {
    throw 'Unexpected files or hashes in the NSIS stage.'
}
foreach ($entry in $entries) {
    $name = $entry.Name
    $hash = $expected[$name].Value
    if ($name -cnotin $names -or $entry.PSIsContainer -or ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $hash -notmatch '^[a-fA-F0-9]{64}$' -or
        (Get-FileHash -LiteralPath $entry.FullName -Algorithm SHA256).Hash -ne $hash) {
        throw "Unexpected NSIS stage entry: $name."
    }
}
if (!(Get-Item -LiteralPath (Join-Path $stage 'rust-licenses.txt')).Length) {
    throw 'The staged desktop Rust licence file is empty.'
}

# Build-output hashes authenticate transport, not the NSIS instructions. Pin the
# whole relocated Tauri program. Normalize only the build fields, arch, and the
# order of the two resource directories from Tauri's unordered set.
$utf8 = [Text.UTF8Encoding]::new($false, $true)
$program = $utf8.GetString([IO.File]::ReadAllBytes((Join-Path $stage 'installer.nsi'))).Replace("`r`n", "`n")
if (!$program.StartsWith('!include "sign-uninstaller.nsh"' + "`n", [StringComparison]::Ordinal)) {
    throw 'The NSIS program does not include the uninstaller signing hook.'
}
$program = $program -creplace '(?m)^(!define VERSION )"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?"$', '${1}"<build-value>"'
$program = $program -creplace '(?m)^(!define VERSIONWITHBUILD )"[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+"$', '${1}"<build-value>"'
$program = $program -creplace '(?m)^(!define ARCH )"(?:x64|arm64)"$', '${1}"<build-value>"'
$program = $program -creplace '(?m)^(!define ESTIMATEDSIZE )"[0-9]+"$', '${1}"<build-value>"'
$binDir = '    CreateDirectory "$INSTDIR\bin"'
$rootDir = '    CreateDirectory "$INSTDIR\"'
$program = $program.Replace("$rootDir`n$binDir`n", "$binDir`n$rootDir`n")
$sha256 = [Security.Cryptography.SHA256]::Create()
try { $programHash = [BitConverter]::ToString($sha256.ComputeHash($utf8.GetBytes($program))).Replace('-', '') }
finally { $sha256.Dispose() }
if ($programHash -ne '5631a141ceb21b57ee82f5232e702bf77785c088ec8d6e21ee0c0b8c5e0a1148') {
    throw 'The NSIS program does not match the pinned Tauri template.'
}
$includes = @{
    'utils.nsh' = '93ed237ced57560498216a831d1507d04991e6ed80cb910ccc8f2b08b5b0b085'
    'FileAssociation.nsh' = 'e933990b06dceac358fc1a4e71cb55c7dc9783ad4df8fc2c6248118a7ad4d348'
    'English.nsh' = '600db7a9485b2f714f96e132aec974be4d6bd40d6b118243949559166c933d82'
    'notices.nsh' = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot 'notices.nsh')).Hash
    'package-lock.nsh' = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot 'package-lock.nsh')).Hash
}
foreach ($name in $includes.Keys) {
    if ((Get-FileHash -LiteralPath (Join-Path $stage $name)).Hash -ne $includes[$name]) {
        throw "The NSIS include does not match its trusted copy: $name."
    }
}

$makeNsis = Join-Path $nsis 'makensis.exe'
$plugins = Join-Path $nsis 'Plugins/x86-unicode/additional'
if (!(Test-Path -PathType Leaf -LiteralPath $makeNsis) -or
    !(Test-Path -PathType Leaf -LiteralPath (Join-Path $plugins 'nsis_tauri_utils.dll'))) {
    throw 'The pinned NSIS compiler or Tauri NSIS plugin is absent.'
}

. "$PSScriptRoot/windows-authenticode.ps1"
$signer = Get-WindowsSigner

Push-Location -LiteralPath $stage
try {
    Sign-ReleaseFile (Join-Path $stage 'collab-desktop.exe') $signer
    Sign-ReleaseFile (Join-Path $stage 'collab.exe') $signer
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'sign-uninstaller.nsh') -Destination $stage
    $env:COLLAB_SIGNTOOL = $signer.Tool
    $env:COLLAB_SIGNER_SHA1 = $signer.Thumbprint
    $env:COLLAB_NSIS_PLUGIN_DIR = $plugins
    # NSIS must use the toolset alongside makensis, not a caller's NSISDIR.
    Remove-Item Env:NSISDIR, Env:NSISCONFDIR -ErrorAction SilentlyContinue
    & $makeNsis -INPUTCHARSET UTF8 -OUTPUTCHARSET UTF8 -V2 installer.nsi
    if ($LASTEXITCODE -ne 0) { throw 'Could not assemble the signed NSIS installer.' }
    Sign-ReleaseFile (Join-Path $stage 'nsis-output.exe') $signer
} finally {
    Remove-Item Env:COLLAB_SIGNTOOL, Env:COLLAB_SIGNER_SHA1, Env:COLLAB_NSIS_PLUGIN_DIR -ErrorAction SilentlyContinue
    Pop-Location
}
