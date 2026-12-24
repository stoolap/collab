param(
    [ValidateSet('before','after')][string] $Variant = 'after',
    [ValidateSet('cpu','shot','cold','cold-settled','cycles')][string] $Phase = 'shot',
    [switch] $Cleanup
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$task = Split-Path -Leaf $root
# Case-sensitive: in a Turkish Windows a match that ignores case does not find `I` in a-z.
if ($task -cnotmatch '^collab-measure-[a-zA-Z0-9]{8}$') { throw 'Not a trial folder' }

function Stop-Trial {
    Stop-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    Get-CimInstance Win32_Process | Where-Object {
        $_.ProcessId -ne $PID -and ($_.ExecutablePath -like "$root\*" -or $_.CommandLine -like "*$root\*")
    } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
}
if ($Cleanup) { Stop-Trial; return }

New-Item -ItemType Directory "$root\evidence" | Out-Null
try {
    if (!(Get-Process explorer -ErrorAction SilentlyContinue)) { throw 'No signed-in desktop session' }
    if (Get-Process collab-desktop -ErrorAction SilentlyContinue) { throw 'Another Collab desktop app is open' }
    tar.exe xzf "$root\app.tgz" -C $root
    if ($LASTEXITCODE) { throw 'Cannot unpack trial runtime' }
    $user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    $action = New-ScheduledTaskAction -Execute conhost.exe -Argument "--headless powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$root\session.ps1`" $Variant $Phase"
    $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
    Register-ScheduledTask -TaskName $task -Action $action -Principal $principal | Out-Null
    Start-ScheduledTask -TaskName $task
    for ($i = 0; $i -lt 800 -and !(Test-Path "$root\done.txt"); $i++) {
        Start-Sleep -Seconds 1
        if ($i -gt 5 -and (Get-ScheduledTask $task).State -ne 'Running') { break }
    }
    if (!(Test-Path "$root\done.txt")) { throw 'The interactive session did not finish' }
} catch {
    "NOT MEASURED: $_" | Tee-Object -FilePath "$root\evidence\session-error.txt"
} finally {
    Stop-Trial
    Get-Content "$root\evidence\session.txt" -Encoding UTF8 -ErrorAction SilentlyContinue
    Push-Location $root
    try {
        tar.exe czf evidence.tgz evidence
        if ($LASTEXITCODE) { throw 'Cannot archive trial evidence' }
    } finally { Pop-Location }
}
