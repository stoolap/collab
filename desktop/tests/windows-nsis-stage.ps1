# Run with PowerShell on Windows. No signing tools, certificate store or network needed.
$ErrorActionPreference = 'Stop'
$package = Join-Path (Split-Path -Parent $PSScriptRoot) 'package'
$trial = Join-Path ([IO.Path]::GetTempPath()) ('collab-nsis-' + [guid]::NewGuid())
$generated = Join-Path $trial 'generated with spaces'
$stage = Join-Path $trial 'stage elsewhere'
New-Item -ItemType Directory -Path $generated -Force | Out-Null
try {
    $inputs = foreach ($name in 'collab-desktop.exe', 'collab.exe', 'icon.ico', 'notice-icon.png', 'rust-licenses.txt') {
        $file = Join-Path $generated $name
        [IO.File]::WriteAllText($file, $name)
        $file
    }
    foreach ($name in 'utils.nsh', 'FileAssociation.nsh', 'English.nsh') {
        [IO.File]::WriteAllText((Join-Path $generated $name), '')
    }
    $nsi = Join-Path $generated 'installer.nsi'
    $original = @"
!include "\\?\$package\notices.nsh"
!include "$generated\English.nsh"
!define ADDITIONALPLUGINSPATH "$generated\plugins"
!define MAINBINARYSRCPATH "$($inputs[0])"
!define INSTALLERICON "$($inputs[2].Replace('\', '/'))"
File /a "/oname=bin\collab.exe" "$($inputs[1])"
File /a "/oname=notice-icon.png" "$($inputs[3])"
File /a "/oname=rust-licenses.txt" "$($inputs[4])"
"@
    [IO.File]::WriteAllText($nsi, $original)
    $parameters = @{
        Generated = $generated; Desktop = $inputs[0]; Cli = $inputs[1]
        Icon = $inputs[2]; NoticeIcon = $inputs[3]; RustLicenses = $inputs[4]; Output = $stage
    }
    & "$package/stage-windows-nsis.ps1" @parameters
    $relocated = Get-Content -Raw -LiteralPath (Join-Path $stage 'installer.nsi')
    foreach ($line in '!include "sign-uninstaller.nsh"', '!include "notices.nsh"', '!include "English.nsh"',
        '!define MAINBINARYSRCPATH "collab-desktop.exe"', '!define INSTALLERICON "icon.ico"',
        'File /a "/oname=bin\collab.exe" "collab.exe"', 'File /a "/oname=notice-icon.png" "notice-icon.png"',
        'File /a "/oname=rust-licenses.txt" "rust-licenses.txt"',
        '!define ADDITIONALPLUGINSPATH "$%COLLAB_NSIS_PLUGIN_DIR%"') {
        if (!$relocated.Contains($line)) { throw "Missing relocated line: $line" }
    }
    if (@(Get-ChildItem -LiteralPath $stage).Count -ne 11) { throw 'Wrong number of stage entries.' }

    $manifest = @{}
    foreach ($file in Get-ChildItem -LiteralPath $stage) {
        $manifest[$file.Name] = (Get-FileHash -LiteralPath $file.FullName).Hash
    }
    $hashes = ConvertTo-Json -Compress -InputObject $manifest
    $extra = Join-Path $stage 'extra.exe'
    [IO.File]::WriteAllText($extra, '')
    try {
        & "$package/sign-windows-nsis.ps1" -StageDirectory $stage -Hashes $hashes -NsisDirectory $trial
        throw 'The signer accepted an extra file.'
    } catch {
        if ($_.Exception.Message -ne 'Unexpected files or hashes in the NSIS stage.') { throw }
    }
    Remove-Item -LiteralPath $extra
    [IO.File]::AppendAllText((Join-Path $stage 'installer.nsi'), '; changed')
    try {
        & "$package/sign-windows-nsis.ps1" -StageDirectory $stage -Hashes $hashes -NsisDirectory $trial
        throw 'The signer accepted the changed stage.'
    } catch {
        if ($_.Exception.Message -ne 'Unexpected NSIS stage entry: installer.nsi.') { throw }
    }

    $stagedNsi = Join-Path $stage 'installer.nsi'
    foreach ($line in 'File "..\other.exe"', '!include "..\other.nsh"', '!system "unused"', '!execute "unused"') {
        [IO.File]::WriteAllText($stagedNsi, "$relocated`n$line")
        $manifest['installer.nsi'] = (Get-FileHash -LiteralPath $stagedNsi).Hash
        try {
            & "$package/sign-windows-nsis.ps1" -StageDirectory $stage -Hashes (ConvertTo-Json -Compress $manifest) -NsisDirectory $trial
            throw 'The signer accepted an unexpected NSIS path.'
        } catch {
            if ($_.Exception.Message -ne 'The NSIS program does not match the pinned Tauri template.') { throw }
        }
    }

    [IO.File]::WriteAllText($stagedNsi, $relocated)
    $manifest['installer.nsi'] = (Get-FileHash -LiteralPath $stagedNsi).Hash
    $licenses = Join-Path $stage 'rust-licenses.txt'
    [IO.File]::WriteAllText($licenses, '')
    $manifest['rust-licenses.txt'] = (Get-FileHash -LiteralPath $licenses).Hash
    try {
        & "$package/sign-windows-nsis.ps1" -StageDirectory $stage -Hashes (ConvertTo-Json -Compress $manifest) -NsisDirectory $trial
        throw 'The signer accepted empty notices.'
    } catch {
        if ($_.Exception.Message -ne 'The staged desktop Rust licence file is empty.') { throw }
    }
    Remove-Item -LiteralPath $licenses
    $manifest.Remove('rust-licenses.txt')
    try {
        & "$package/sign-windows-nsis.ps1" -StageDirectory $stage -Hashes (ConvertTo-Json -Compress $manifest) -NsisDirectory $trial
        throw 'The signer accepted missing notices.'
    } catch {
        if ($_.Exception.Message -ne 'Unexpected files or hashes in the NSIS stage.') { throw }
    }

    [IO.File]::WriteAllText($nsi, "$original`nFile `"$generated\surprise.dll`"")
    $parameters.Output = Join-Path $trial 'rejected stage'
    try {
        & "$package/stage-windows-nsis.ps1" @parameters
        throw 'The stage accepted an unexpected absolute path.'
    } catch {
        if ($_.Exception.Message -ne 'The NSIS stage still contains a path on the build machine.') { throw }
    }
    'NSIS relocation and tamper checks passed.'
} finally {
    Remove-Item -LiteralPath $trial -Recurse -Force
}
