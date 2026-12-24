$ErrorActionPreference = 'Stop'
$releaseWindows = Split-Path -Parent $PSScriptRoot

foreach ($file in Get-ChildItem -LiteralPath $releaseWindows -Filter '*.ps1' -Recurse) {
    $tokens = $null
    $errors = $null
    $null = [Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref] $tokens, [ref] $errors)
    if ($errors) { throw "PowerShell syntax error in $($file.Name)." }
}

. "$releaseWindows/simplysign.ps1"
$env:RUNNER_OS = 'Windows'
$env:RUNNER_ARCH = 'X64'
$env:RUNNER_ENVIRONMENT = 'self-hosted'
$env:GITHUB_REF = 'refs/heads/main'
function Expect-Stop([scriptblock] $Call, [string] $Message) {
    try { & $Call }
    catch {
        if ($_.Exception.Message -ceq $Message) { return }
        throw
    }
    throw 'Expected the request to stop.'
}
$runnerError = 'SimplySign requires a GitHub-hosted Windows x64 release or rehearsal runner.'
Expect-Stop { Assert-SimplySignRunner } $runnerError
$env:RUNNER_ENVIRONMENT = 'github-hosted'
$env:GITHUB_REF = 'refs/heads/other'
Expect-Stop { Assert-SimplySignRunner } $runnerError

$env:RUNNER_TEMP = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
$null = New-Item -ItemType Directory -Path $env:RUNNER_TEMP
try {
    $env:GITHUB_EVENT_NAME = 'workflow_dispatch'
    $env:GITHUB_REF = 'refs/tags/v0.0.0'
    Expect-Stop { & "$releaseWindows/rehearse-signing.ps1" -Operation Prepare } 'Run the one-file signing rehearsal by hand on main only.'
    $env:GITHUB_REF = 'refs/heads/main'
    & "$releaseWindows/rehearse-signing.ps1" -Operation Prepare
    # Keep the file size and change one byte. The script must stop before it requests a key.
    $fixture = Join-Path $env:RUNNER_TEMP 'fixture.exe'
    $bytes = [IO.File]::ReadAllBytes($fixture)
    $bytes[-1] = $bytes[-1] -bxor 1
    [IO.File]::WriteAllBytes($fixture, $bytes)
    Expect-Stop { & "$releaseWindows/rehearse-signing.ps1" -Operation Sign } 'The signing rehearsal input does not match the pinned fixture.'
} finally {
    Remove-Item -LiteralPath $env:RUNNER_TEMP -Recurse -Force
}

# Verify teardown without stopping a real process or touching a certificate store.
& {
    $env:ProgramFiles = [IO.Path]::GetTempPath()
    function Get-Process { }
    function Get-ChildItem {
        if ($testKey) { [pscustomobject] @{ HasPrivateKey = $true } }
    }
    $testKey = $false
    & "$releaseWindows/disconnect-simplysign.ps1"
    $testKey = $true
    Expect-Stop { & "$releaseWindows/disconnect-simplysign.ps1" } 'A code-signing key is still available after SimplySign exit.'
}
'Signing rehearsal guard, fixture, and teardown tests passed.'
