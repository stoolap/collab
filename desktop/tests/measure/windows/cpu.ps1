param([ValidateSet('window','memory','idle','stream')][string] $Mode, [int] $App, [string] $Name)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\window.ps1"

function Find-Window($Name) {
    foreach ($w in [TrialWindow]::Windows($App)) {
        if ([TrialWindow]::Title($w).StartsWith($Name)) { return $w }
    }
    return [IntPtr]::Zero
}
if ($Mode -eq 'window') { (Find-Window $Name) -ne [IntPtr]::Zero; exit }

function Snapshot {
    $rows = Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe' OR Name = 'collab.exe' OR Name = 'collab-desktop.exe'"
    $ids = [Collections.Generic.HashSet[int]]::new(); [void]$ids.Add($App)
    foreach ($row in $rows) {
        if ($row.ExecutablePath -like "$PSScriptRoot\app\*") { [void]$ids.Add([int]$row.ProcessId) }
    }
    do {
        $count = $ids.Count
        foreach ($row in $rows) {
            if ($ids.Contains([int]$row.ParentProcessId)) { [void]$ids.Add([int]$row.ProcessId) }
        }
    } while ($ids.Count -gt $count)
    $perf = @{}
    Get-CimInstance Win32_PerfRawData_PerfProc_Process | ForEach-Object { $perf[[int]$_.IDProcess] = $_ }
    foreach ($row in $rows) {
        $id = [int]$row.ProcessId
        if (!$ids.Contains($id) -or !$perf.ContainsKey($id)) { continue }
        $kind = switch -Regex ($row.Name) {
            '^collab-desktop\.exe$' { 'app'; break }
            '^collab\.exe$' { 'project'; break }
            default {
                if ($row.CommandLine -match '--type=renderer') { 'page' }
                elseif ($row.CommandLine -match '--type=gpu-process') { 'GPU' }
                else { 'network' }
            }
        }
        [pscustomobject]@{ id = $id; kind = $kind; cpu = $perf[$id].PercentProcessorTime / 10000000; private = $perf[$id].WorkingSetPrivate }
    }
}
function Checked-Coverage {
    $state = [TrialWindow]::Coverage((Find-Window 'Alpha'))
    if ($state -notin 'foreground','visible, not foreground') { throw "Alpha is $state" }
    return $state
}

$kinds = 'app','page','GPU','network','project'
if ($Mode -eq 'memory') {
    $state = Checked-Coverage
    $rows = @(Snapshot)
    ConvertTo-Json -InputObject $rows | Set-Content "$PSScriptRoot\evidence\memory.json"
    $parts = foreach ($kind in $kinds) { '{0} {1:F2}' -f $kind, (($rows | Where-Object kind -eq $kind | Measure-Object private -Sum).Sum / 1MB) }
    $total = ($rows | Measure-Object private -Sum).Sum / 1MB
    "Private working set MiB: $($parts -join ', '), total $('{0:F2}' -f $total), $($rows.Count) processes; Alpha $state"
    exit
}

$samples = @(); $clock = [Diagnostics.Stopwatch]::StartNew(); $idle = [TrialWindow]::Idle(); $inFront = 0
for ($second = 0; $second -le 60; $second++) {
    $wait = 1000 * $second - $clock.ElapsedMilliseconds
    if ($wait -gt 0) { Start-Sleep -Milliseconds $wait }
    if ((Checked-Coverage) -eq 'foreground') { $inFront++ }
    if ([TrialWindow]::Idle() + 0.2 -lt $idle + $clock.Elapsed.TotalSeconds) { throw "Input during $Mode at $second s" }
    if ($second % 10 -eq 0) { $samples += ,@{ at = $clock.Elapsed.TotalSeconds; rows = @(Snapshot) } }
}
ConvertTo-Json -InputObject $samples -Depth 5 | Set-Content "$PSScriptRoot\evidence\$Mode.json"
$used = @{}; foreach ($kind in $kinds) { $used[$kind] = 0.0 }
for ($i = 1; $i -lt $samples.Count; $i++) {
    $prev = @{}; foreach ($row in $samples[$i - 1].rows) { $prev[$row.id] = $row.cpu }
    foreach ($row in $samples[$i].rows) { $used[$row.kind] += [Math]::Max(0.0, $row.cpu - $prev[$row.id]) }
}
$parts = foreach ($kind in $kinds) { '{0} {1:F2}' -f $kind, $used[$kind] }
$total = ($used.Values | Measure-Object -Sum).Sum
$elapsed = $samples[-1].at - $samples[0].at
"CPU $Mode`: $($parts -join ', '), total $('{0:F2}' -f $total) CPU s in $('{0:F2}' -f $elapsed) s, $($samples.Count) samples; Alpha unobscured 61/61, foreground $inFront/61"
