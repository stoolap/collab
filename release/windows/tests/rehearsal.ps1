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
    $env:RUNNER_TEMP = [IO.Path]::GetTempPath()
    if (!$env:ProgramFiles) { $env:ProgramFiles = $env:RUNNER_TEMP }
    $case = @{}
    $path = Get-SimplySignPath
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $client = [pscustomobject] @{ Id = 10; Path = $path; SessionId = $session }
    $second = [pscustomobject] @{ Id = 11; Path = $path; SessionId = $session }
    $otherPath = [pscustomobject] @{ Id = 12; Path = "$path.other"; SessionId = $session }
    $otherSession = [pscustomobject] @{ Id = 13; Path = $path; SessionId = $session + 1 }
    $noPath = [pscustomobject] @{ Id = 14; Path = $null; SessionId = $session }
    function Get-Process { $case.Running }
    function Stop-Process {
        param([Parameter(ValueFromPipeline)] $Process, [switch] $Force)
        process {
            $case.Stopped += $Process.Id
            if (!$case.Stays) { $case.Running = @($case.Running | Where-Object Id -ne $Process.Id) }
        }
    }
    function Start-Sleep([int] $Milliseconds) { $case.Waited += $Milliseconds }
    function Test-Close([object[]] $Running, [bool] $Stays, [string] $Result, [int[]] $Stopped, [int] $Waited, [switch] $Discover) {
        $case.Running = $Running; $case.Stays = $Stays; $case.Stopped = @(); $case.Waited = 0
        try { $said = Close-SimplySignClient -Discover:$Discover } catch { $said = $_.Exception.Message }
        if ($said -cne $Result) { throw "Expected '$Result', got '$said'." }
        if ((($case.Stopped | Select-Object -Unique) -join ',') -cne ($Stopped -join ',')) { throw "Stopped the wrong processes: $Result" }
        if ($case.Waited -ne $Waited) { throw "Waited $($case.Waited) ms: $Result" }
    }

    $none = 'No local SimplySign client was running.'
    $remains = 'The SimplySign client is still running after 10 seconds.'
    $unproven = 'Discovery found no verified SimplySign client to stop.'
    Test-Close @($client, $second) $false 'Local SimplySign client processes stopped: 2.' @(10, 11) 250
    Test-Close @($client) $false 'Local SimplySign client processes stopped: 1.' @(10) 250 -Discover
    Test-Close @() $false $unproven @() 0 -Discover
    Test-Close @($otherPath) $false $unproven @() 0 -Discover
    Test-Close @($client) $true $remains @(10) 10000
    Test-Close @() $false $none @() 0
    Test-Close @($otherPath, $otherSession) $false $none @() 0
    Test-Close @($noPath) $false $remains @() 10000

    # The mocks above also keep this call from a real client if the guard is lost.
    $case.Running = @()
    foreach ($name in 'CERTUM_ACCOUNT', 'CERTUM_TOTP_SEED') {
        [Environment]::SetEnvironmentVariable($name, 'test')
        try { Expect-Stop { & "$releaseWindows/disconnect-simplysign.ps1" } 'Do not give secrets to the script that closes SimplySign.' }
        finally { [Environment]::SetEnvironmentVariable($name, $null) }
    }
}
'Signing rehearsal guard, fixture, and teardown tests passed.'
