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
    $case = @{ Actions = @(); ExitCodes = @(); StopCount = 0; TimeOut = $false; ToolKilled = $false; ClientEnds = $false }
    $path = Get-SimplySignPath
    $client = [pscustomobject] @{ Path = $path; Id = 10; HasExited = $false; Handle = 1; SessionId = [Diagnostics.Process]::GetCurrentProcess().SessionId }
    function Get-Process { $client }
    function Assert-SimplySignClient($Path) { if ($Path -cne $client.Path) { throw 'Wrong client path.' } }
    function Stop-Process {
        param([Parameter(ValueFromPipeline)] $Process, [switch] $PassThru)
        process { $case.StopCount++; $Process }
    }
    function Wait-Process { param([Parameter(ValueFromPipeline)] $Process, $Timeout) process { } }
    function Start-Process($FilePath, $ArgumentList, [switch] $NoNewWindow, [switch] $PassThru) {
        $case.Actions += $ArgumentList[0]
        if ($ArgumentList[1] -ne $client.Id) { throw 'Wrong client PID.' }
        $tool = [pscustomobject] @{ ExitCode = $case.ExitCodes[$case.Actions.Count - 1]; State = $case; Client = $client }
        $tool | Add-Member ScriptMethod WaitForExit {
            if ($this.State.ClientEnds) { $this.Client.HasExited = $true }
            !$this.State.TimeOut
        }
        $tool | Add-Member ScriptMethod Kill { $this.State.ToolKilled = $true }
        $tool | Add-Member ScriptMethod Dispose { }
        $tool
    }

    $case.ExitCodes = @(0)
    Close-SimplySignClient -Discover
    if ($case.Actions -join ',' -cne 'Confirm' -or $case.StopCount -ne 1) { throw 'Discovery did not stop after checking Connect.' }
    $case.Actions = @(); $case.ExitCodes = @(0, 0)
    Close-SimplySignClient
    if ($case.Actions -join ',' -cne 'Disconnect,Confirm' -or $case.StopCount -ne 2) { throw 'Teardown did not confirm the local transition.' }
    $case.Actions = @(); $case.ExitCodes = @(2)
    Expect-Stop { Close-SimplySignClient } 'No unique SimplySign context menu owned by the verified client was found.'
    if ($case.Actions -join ',' -cne 'Disconnect' -or $case.StopCount -ne 3) { throw 'An untrusted menu did not stop teardown.' }
    $case.Actions = @(); $case.ExitCodes = @(0, 3)
    Expect-Stop { Close-SimplySignClient } 'The verified SimplySign menu did not show the expected action and invoke pattern.'
    if ($case.StopCount -ne 4) { throw 'An unconfirmed transition left the client running.' }
    $case.Actions = @(); $case.ExitCodes = @(0); $case.TimeOut = $true
    Expect-Stop { Close-SimplySignClient } 'The SimplySign menu check timed out.'
    if (!$case.ToolKilled -or $case.StopCount -ne 5) { throw 'The timeout did not stop the menu check and the client.' }
    $case.Actions = @(); $case.TimeOut = $false; $case.ClientEnds = $true
    Expect-Stop { Close-SimplySignClient } 'The SimplySign menu check could not complete.'
    if ($case.Actions -join ',' -cne 'Disconnect') { throw 'A dead client was treated as a positive disconnect.' }
}
'Signing rehearsal guard, fixture, and teardown tests passed.'
