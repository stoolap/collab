# Prepare the portable NSIS tools before the signing session starts.
param([Parameter(Mandatory = $true)][string] $Output)

$ErrorActionPreference = 'Stop'
$Output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $Output) { throw 'The NSIS tool directory must not exist.' }
New-Item -ItemType Directory -Path $Output | Out-Null

function Save-Verified([string] $Url, [string] $Path, [string] $Sha256) {
    Invoke-WebRequest -Uri $Url -OutFile $Path
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Sha256) {
        throw "NSIS tool hash mismatch: $(Split-Path -Leaf $Path)."
    }
}

$zip = Join-Path $Output 'nsis-3.13.zip'
$nsis = Join-Path $Output 'nsis-3.13'
Save-Verified 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip' `
    $zip 'ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8'
Expand-Archive -LiteralPath $zip -DestinationPath $Output
Remove-Item -LiteralPath $zip
$plugins = Join-Path $nsis 'Plugins/x86-unicode/additional'
New-Item -ItemType Directory -Path $plugins -Force | Out-Null
Save-Verified 'https://github.com/tauri-apps/nsis-tauri-utils/releases/download/nsis_tauri_utils-v0.5.3/nsis_tauri_utils.dll' `
    (Join-Path $plugins 'nsis_tauri_utils.dll') '5ba143b5db4a87d32d6e7802e033330aae56cbceabe0d1e3ba41948385ad4709'
