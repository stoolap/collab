param([Parameter(Mandatory)] [ValidateSet('Prepare', 'Sign')] [string] $Operation)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../../desktop/package/windows-authenticode.ps1"
. "$PSScriptRoot/simplysign.ps1"
Assert-SimplySignRunner
if ($env:GITHUB_REF -cne 'refs/heads/main' -or $env:GITHUB_EVENT_NAME -cne 'workflow_dispatch') {
    throw 'Run the one-file signing rehearsal by hand on main only.'
}

$file = Join-Path $env:RUNNER_TEMP 'fixture.exe'
if ($Operation -eq 'Prepare') {
    $bytes = [Convert]::FromBase64String((Get-Content -Raw -LiteralPath "$PSScriptRoot/fixture.exe.b64"))
    $stream = [IO.File]::Open($file, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    try { $stream.Write($bytes, 0, $bytes.Length) }
    finally { $stream.Dispose() }
}

$inputFile = Get-Item -LiteralPath $file
$hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
if ($inputFile.Length -ne 1024 -or ($inputFile.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    $hash -ne '78f9aaf205e55f208cd6078b17741f7d9c5fd22148939357a93423502573502f') {
    throw 'The signing rehearsal input does not match the pinned fixture.'
}
if ($Operation -eq 'Sign') {
    Sign-ReleaseFile $file (Get-WindowsSigner)
    'The rehearsal fixture has a valid timestamped Authenticode signature.'
}
