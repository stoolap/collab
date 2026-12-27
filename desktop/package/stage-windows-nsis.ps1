# Keep the Tauri-generated NSIS program and its inputs, not the unsigned installer.
param(
    [Parameter(Mandatory = $true)][string] $Generated,
    [Parameter(Mandatory = $true)][string] $Desktop,
    [Parameter(Mandatory = $true)][string] $Cli,
    [Parameter(Mandatory = $true)][string] $Icon,
    [Parameter(Mandatory = $true)][string] $NoticeIcon,
    [Parameter(Mandatory = $true)][string] $RustLicenses,
    [Parameter(Mandatory = $true)][string] $Output
)

$ErrorActionPreference = 'Stop'
$source = [IO.File]::ReadAllText((Join-Path $Generated 'installer.nsi'))
$inputs = @{
    'collab-desktop.exe' = $Desktop
    'collab.exe' = $Cli
    'icon.ico' = $Icon
    'notice-icon.png' = $NoticeIcon
    'rust-licenses.txt' = $RustLicenses
    'notices.nsh' = Join-Path $PSScriptRoot 'notices.nsh'
    'English.nsh' = Join-Path $Generated 'English.nsh'
}
foreach ($name in $inputs.Keys) {
    $path = (Get-Item -LiteralPath $inputs[$name]).FullName
    # Tauri resolves junctions on some inputs. Require the same file bytes,
    # rather than the same spelling of the path through a build cache.
    $leaf = Split-Path -Leaf $path
    $pattern = '(?i)"(?:\\\\\?\\)?(?<file>[a-z]:[\\/][^"\r\n]*[\\/]' + [regex]::Escape($leaf) + ')"'
    $references = @([regex]::Matches($source, $pattern) | ForEach-Object { $_.Groups['file'].Value } | Sort-Object -Unique)
    if ($references.Count -ne 1 -or
        (Get-FileHash -LiteralPath $references[0]).Hash -ne (Get-FileHash -LiteralPath $path).Hash) {
        throw "Tauri did not embed the expected input for $name."
    }
    $source = $source -replace $pattern, ('"' + $name + '"')
}
$pluginPattern = '(?m)^!define ADDITIONALPLUGINSPATH "[^"\r\n]+"\r?$'
if ($source -notmatch $pluginPattern) { throw 'Tauri did not emit an NSIS plugin path.' }
$source = $source -replace $pluginPattern, '!define ADDITIONALPLUGINSPATH "$%COLLAB_NSIS_PLUGIN_DIR%"'
if ($source -match '(?im)(?:"|\s)(?:[a-z]:[\\/]|\\\\\?\\)') {
    throw 'The NSIS stage still contains a path on the build machine.'
}

New-Item -ItemType Directory -Path $Output | Out-Null
foreach ($name in $inputs.Keys) {
    Copy-Item -LiteralPath $inputs[$name] -Destination (Join-Path $Output $name)
}
foreach ($name in 'utils.nsh', 'FileAssociation.nsh') {
    Copy-Item -LiteralPath (Join-Path $Generated $name) -Destination (Join-Path $Output $name)
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'package-lock.nsh') -Destination $Output
# The signed compile runs this hook before it embeds the generated uninstaller.
$source = "!include `"sign-uninstaller.nsh`"`r`n$source"
[IO.File]::WriteAllText((Join-Path $Output 'installer.nsi'), $source)
