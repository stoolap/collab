param(
    [ValidateSet('before','after')][string] $Variant,
    [ValidateSet('cpu','shot','cold','cold-settled','cycles')][string] $Phase
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$log = "$root\evidence\session.txt"
$packageLock = Join-Path ([Environment]::GetFolderPath('UserProfile')) '.collab\desktop-install\windows.lock'
try {
    "Windows $([Environment]::OSVersion.Version) $env:PROCESSOR_ARCHITECTURE" | Set-Content -Encoding UTF8 $log
    . "$root\window.ps1"
    for ($i = 0; $i -lt 45 -and [TrialWindow]::Idle() -lt 180; $i++) { Start-Sleep -Seconds 4 }
    $idle = [TrialWindow]::Idle()
    "No input for $([int]$idle) s" | Add-Content $log
    if ($idle -lt 180) { throw '180 seconds without input not confirmed' }
    $state = @(& "$root\probe.ps1")
    $state | Add-Content $log
    if ($state -notcontains 'session: unlocked' -or $state -notcontains 'console display: on') { throw 'No confirmed unlocked session with display on' }
    # A session nobody touched since sign-in has no front window. It may start only if no app shows a window.
    $open = @([TrialWindow]::OnScreen() | ForEach-Object { (Get-Process -Id $_).ProcessName }) + @(Get-Process consent, LogonUI, CredentialUIBroker -ErrorAction SilentlyContinue | ForEach-Object ProcessName) | Sort-Object -Unique
    "windows on the screen: $($open -join ', ')" | Add-Content $log
    $untouched = $state -contains 'foreground: none' -and !@($open | Where-Object { $_ -ne 'explorer' })
    if (!$untouched -and !($state -match '^foreground: explorer\.exe / (Progman|WorkerW|Shell_TrayWnd)$')) { throw 'Another window is in front; no trial process was started' }
    if (Get-Process collab-desktop -ErrorAction SilentlyContinue) { throw 'Another Collab desktop app is open' }
    $exists = Test-Path -LiteralPath $packageLock -PathType Leaf
    "Package lock exists before: $exists" | Add-Content $log
    if ($exists) {
        $probe = $null
        try {
            $probe = [IO.File]::Open($packageLock, 'Open', 'ReadWrite', 'ReadWrite')
            $probe.Lock(0, 1)
        } catch { throw 'Cannot take the package lock; no trial process was started' }
        finally { if ($probe) { $probe.Dispose() } }
    }
    $script = if ($Phase -eq 'cpu') { 'cpu' } else { 'native' }
    # cmd appends Node's UTF-8 output to the same log.
    cmd.exe /c "node.exe `"$root\$script.mjs`" `"$root`" $Variant $Phase >> `"$log`" 2>&1"
    if ($LASTEXITCODE -eq 2) { 'MEASURED: draft mismatch; see drafts.json' | Add-Content $log }
    elseif ($LASTEXITCODE) { "NOT MEASURED: Node status $LASTEXITCODE" | Add-Content $log }
} catch {
    "NOT MEASURED: $_" | Add-Content $log
} finally {
    "Package lock exists after: $(Test-Path -LiteralPath $packageLock -PathType Leaf)" | Add-Content $log
    'finished' | Set-Content "$root\done.txt"
}
