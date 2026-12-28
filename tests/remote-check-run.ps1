# Run by tests/remote-check.sh on Windows. Runs cargo fmt, clippy and nextest
# in $Dir\src, or desktop/check.sh with -Desktop, each with its own wall-clock
# limit, under a home, temp and cargo home inside $Dir. Writes
# $Dir\logs\STAGE.log and one line per stage to $Dir\logs\stages:
# "STAGE EXIT SECONDS DEADLINE". Every 30 s it writes the free memory and the
# number of its own processes to its output and to $Dir\logs\health.
param(
    [Parameter(Mandatory = $true)][string] $Dir,
    [Parameter(Mandatory = $true)][int] $FmtLimit,
    [Parameter(Mandatory = $true)][int] $BuildLimit,
    [int] $Jobs = 0,
    [switch] $Desktop
)

$ErrorActionPreference = 'Stop'
$runner = Get-Process -Id $PID
$identity = "$PID $($runner.StartTime.ToUniversalTime().Ticks)"
[IO.File]::WriteAllText((Join-Path $Dir 'runner.pid'), $identity)
# The caller removes $Dir. If its connection is lost, this second process
# does: it ends the runner at the limit of the whole run, waits 2 minutes for
# the caller, and deletes $Dir only while the folder is still this run's.
$stages = if ($Desktop -or (Test-Path -LiteralPath (Join-Path $Dir 'filter'))) { 1 } else { 2 }
$watch = @"
`$dir = '$($Dir -replace "'", "''")'
`$until = (Get-Date).AddSeconds($($stages * $BuildLimit + $FmtLimit + 180))
`$p = Get-Process -Id $PID -ErrorAction SilentlyContinue
if (`$p) {
    `$null = `$p.Handle
    if (`$p.StartTime.ToUniversalTime().Ticks -eq $($runner.StartTime.ToUniversalTime().Ticks)) {
        while (-not `$p.WaitForExit(2000) -and (Get-Date) -lt `$until) { }
        if (-not `$p.HasExited) { `$p.Kill(); `$null = `$p.WaitForExit(10000) }
    }
}
`$file = Join-Path `$dir 'runner.pid'
function Test-Mine { (Test-Path -LiteralPath `$file) -and [IO.File]::ReadAllText(`$file) -eq '$identity' }
`$until = (Get-Date).AddSeconds(120)
while ((Test-Mine) -and (Get-Date) -lt `$until) { Start-Sleep -Seconds 2 }
if (Test-Mine) { cmd.exe /d /c rmdir /s /q `$dir }
"@
# WMI starts it: sshd ends the processes of its session.
$made = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
    CommandLine = 'powershell.exe -NoProfile -NonInteractive -EncodedCommand ' +
        [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($watch))
}
if ($made.ReturnValue) { throw "cannot start the cleanup process: $($made.ReturnValue)" }
New-Item -Type Directory -Path (Join-Path $Dir 'tmp') | Out-Null
$env:TEMP = $env:TMP = Join-Path $Dir 'tmp'
# The runner owns the only job handle. Windows stops all its descendants when
# the handle closes, including grandchildren whose parents already ended.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class CollabCheckJob {
    [StructLayout(LayoutKind.Sequential)]
    struct Limits {
        public long ProcessTime, JobTime;
        public uint Flags;
        public UIntPtr MinimumWorkingSet, MaximumWorkingSet;
        public uint ActiveProcesses;
        public UIntPtr Affinity;
        public uint Priority, Scheduling;
        public ulong ReadCount, WriteCount, OtherCount, ReadBytes, WriteBytes, OtherBytes;
        public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct Accounting {
        public long UserTime, KernelTime, PeriodUserTime, PeriodKernelTime;
        public uint PageFaults, Total, Active, Terminated;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryInformationJobObject(IntPtr job, int kind, out Accounting value, uint size, IntPtr used);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr CreateJobObject(IntPtr attributes, IntPtr name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetInformationJobObject(IntPtr job, int kind, ref Limits limits, uint size);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr handle);

    static IntPtr job;

    // The processes of the job that run now, with the runner.
    public static uint Active() {
        Accounting now;
        if (!QueryInformationJobObject(job, 1, out now, (uint)Marshal.SizeOf(typeof(Accounting)), IntPtr.Zero)) throw new Win32Exception();
        return now.Active;
    }

    public static void Enter() {
        job = CreateJobObject(IntPtr.Zero, IntPtr.Zero);
        if (job == IntPtr.Zero) throw new Win32Exception();
        var limits = new Limits { Flags = 0x2000 }; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if (!SetInformationJobObject(job, 9, ref limits, (uint)Marshal.SizeOf(typeof(Limits))) ||
            !AssignProcessToJobObject(job, GetCurrentProcess())) {
            var error = new Win32Exception();
            CloseHandle(job);
            throw error;
        }
        // Keep the non-inheritable handle open until the runner exits.
    }
}
'@
[CollabCheckJob]::Enter()
$sysroot = (& (Join-Path $env:USERPROFILE '.cargo\bin\rustc.exe') --print sysroot).Trim()
$cargo = Join-Path $sysroot 'bin\cargo.exe'
$logs = Join-Path $Dir 'logs'
foreach ($name in @('home', 'appdata', 'localappdata', 'cargo', 'logs')) {
    New-Item -Type Directory -Path (Join-Path $Dir $name) | Out-Null
}
$vendor = Join-Path $Dir 'vendor'
[IO.File]::WriteAllText((Join-Path $Dir 'cargo\config.toml'),
    "[source.crates-io]`nreplace-with = `"vendored-sources`"`n[source.vendored-sources]`ndirectory = '$vendor'`n")
# A hung test ends as TIMEOUT after 2 minutes, before the stage limit.
$nextestConfig = Join-Path $Dir 'nextest.toml'
[IO.File]::WriteAllText($nextestConfig, "[profile.default]`nslow-timeout = { period = '30s', terminate-after = 4 }`n")
Get-ChildItem Env: | Where-Object { $_.Name -match '^(COLLAB|OPENAI|ANTHROPIC|CLAUDE|CODEX|CARGO|RUSTUP)_' } |
    ForEach-Object { [Environment]::SetEnvironmentVariable($_.Name, $null, 'Process') }
$env:Path = (Join-Path $sysroot 'bin') + ';' + $env:Path + ';' + (Join-Path $env:USERPROFILE '.cargo\bin') +
    ';C:\Program Files\LLVM\bin;C:\Program Files\Git\cmd'
$env:HOME = $env:USERPROFILE = Join-Path $Dir 'home'
$env:APPDATA = Join-Path $Dir 'appdata'
$env:LOCALAPPDATA = Join-Path $Dir 'localappdata'
$env:CARGO_HOME = Join-Path $Dir 'cargo'
$env:CARGO_TARGET_DIR = Join-Path $Dir 'target'
$env:CARGO_NET_OFFLINE = 'true'
$env:COLLAB_NO_UPDATE = '1'
$env:GIT_CONFIG_NOSYSTEM = '1'
$browserFile = Join-Path $Dir 'browser'
if (Test-Path -LiteralPath $browserFile) { $env:COLLAB_BROWSER = [IO.File]::ReadAllText($browserFile) }
$src = Join-Path $Dir 'src'
Write-Output "Windows $env:PROCESSOR_ARCHITECTURE"
& $cargo -V

# "collab-check: running BINARY TEST" for each test binary of this run that
# runs now: nextest starts one process per test, with --exact and its name.
function Get-RunningTests {
    $target = Join-Path $Dir 'target\'
    foreach ($p in Get-CimInstance Win32_Process) {
        if ($p.ExecutablePath -and $p.ExecutablePath.StartsWith($target) -and $p.CommandLine -match '--exact\s+"?([^"\s]+)') {
            $binary = [IO.Path]::GetFileNameWithoutExtension($p.ExecutablePath) -replace '-[0-9a-f]{16}$', ''
            "collab-check: running $binary $($Matches[1])`n"
        }
    }
}

function Get-FailedSignIns { ([ADSI]"WinNT://$env:COMPUTERNAME/$env:USERNAME,user").BadPasswordAttempts.Value }
$failedBefore = Get-FailedSignIns

function Write-Health {
    $os = Get-CimInstance Win32_OperatingSystem
    $line = '{0:s}Z free {1} MB, commit free {2} MB, own processes {3}, failed sign-ins {4}' -f [DateTime]::UtcNow,
        [int]($os.FreePhysicalMemory / 1024), [int]($os.FreeVirtualMemory / 1024), [CollabCheckJob]::Active(), (Get-FailedSignIns)
    [IO.File]::AppendAllText((Join-Path $logs 'health'), "$line`n")
    Write-Output $line
}

# On the limit, note the log length and the running tests, then stop the
# whole process tree. What the stop makes nextest write goes after the mark.
function Invoke-Stage([string] $Name, [int] $Limit, [string] $Arguments, [string] $Program = $cargo) {
    Write-Output ">>> $Name"
    Write-Health
    $log = Join-Path $logs "$Name.log"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-Process -FilePath $Program -ArgumentList $Arguments -WorkingDirectory $src -NoNewWindow -PassThru `
        -RedirectStandardOutput "$log.out" -RedirectStandardError "$log.err"
    try {
        # Windows PowerShell needs an open handle to read the exit code after waiting.
        $null = $process.Handle
        $health = 30
        do {
            $left = [Math]::Max(0, $Limit * 1000 - $clock.ElapsedMilliseconds)
            $hit = -not $process.WaitForExit([Math]::Min(1000, $left))
            if ($hit -and $clock.Elapsed.TotalSeconds -ge $health) { Write-Health; $health += 30 }
            # Windows locks the account after some failed sign-ins. Then sshd
            # refuses it too.
            $failed = (Get-FailedSignIns) - $failedBefore
        } while ($hit -and $left -gt 1000 -and $failed -lt 1)
        $cut = @(0, 0)
        if ($hit) {
            $cut = @((Get-Item -LiteralPath "$log.out").Length, (Get-Item -LiteralPath "$log.err").Length)
            $running = -join @(Get-RunningTests)
            $ErrorActionPreference = 'Continue'
            & "$env:SystemRoot\System32\taskkill.exe" /PID $process.Id /T /F *> $null
            $ErrorActionPreference = 'Stop'
            $null = $process.WaitForExit(10000)
        }
        $out = [IO.File]::ReadAllBytes("$log.out")
        $err = [IO.File]::ReadAllBytes("$log.err")
        $utf8 = [Text.Encoding]::UTF8
        if ($hit) {
            # Cut at the last whole line before the limit.
            if ($cut[0]) { $cut[0] = [Array]::LastIndexOf($out, [byte]10, [int]$cut[0] - 1) + 1 }
            if ($cut[1]) { $cut[1] = [Array]::LastIndexOf($err, [byte]10, [int]$cut[1] - 1) + 1 }
            $text = $utf8.GetString($out, 0, $cut[0]) + $utf8.GetString($err, 0, $cut[1]) + $running +
                "collab-check: deadline`n" + $utf8.GetString($out, $cut[0], $out.Length - $cut[0]) +
                $utf8.GetString($err, $cut[1], $err.Length - $cut[1])
        } else {
            $text = $utf8.GetString($out) + $utf8.GetString($err)
        }
        [IO.File]::WriteAllText($log, $text)
        Remove-Item -LiteralPath "$log.out", "$log.err"
        # A program can end by itself before the failed sign-in is seen: the
        # stage does not pass then either.
        $code = if ($hit) { 124 } elseif ($failed -ge 1) { 126 } elseif ($null -eq $process.ExitCode) { 125 } else { $process.ExitCode }
        $seconds = [int]$clock.Elapsed.TotalSeconds
        # The connection that brings the logs back can fail.
        $lines = $text.TrimEnd() -split "`n"
        $lines | Select-String -Pattern '^ *(FAIL|TIMEOUT|ABORT) \[|panicked at|^error' -Context 0, 4 | Select-Object -First 30 | Out-String -Width 400
        Write-Output ($lines | Select-Object -Last 40)
        Write-Output "<<< $Name exit $code ${seconds}s"
        Write-Health
        [IO.File]::AppendAllText((Join-Path $logs 'stages'), "$Name $code $seconds $([int]$hit)`n")
        # This also keeps the next stages from starting.
        if ($failed -ge 1) { throw "stopped: $failed failed sign-ins to this account during the run" }
    } finally {
        $process.Dispose()
    }
}

$filterFile = Join-Path $Dir 'filter'
$nextest = "nextest run --config-file `"$nextestConfig`" --locked --no-fail-fast --color never --status-level pass --final-status-level none"
if ($Jobs) { $nextest += " --test-threads $Jobs" }
if (Test-Path -LiteralPath $filterFile) {
    # Start-Process takes a Windows command line, not an argv array. Escape
    # backslashes before quotes (including the final quote) by CRT rules.
    $filter = [IO.File]::ReadAllText($filterFile)
    $quoted = '"' + (($filter -replace '(\\*)"', '$1$1\"') -replace '(\\+)$', '$1$1') + '"'
    $stage = 'test'
    if ($Desktop) {
        $stage = 'desktop'
        $src = Join-Path $src 'desktop'
    }
    Invoke-Stage $stage $BuildLimit "$nextest -E $quoted"
} elseif ($Desktop) {
    # The Web dependencies come from npm. Their cache is in Git's /tmp, which is $env:TEMP: it goes with $Dir.
    $env:COLLAB_WEB_DEPS_CACHED_ONLY = '0'
    # bin\bash.exe adds Git's own tools to PATH, as the shell of a CI step does.
    Invoke-Stage 'desktop' $BuildLimit 'desktop/check.sh --locked --no-fail-fast --color never --status-level pass --final-status-level none' `
        'C:\Program Files\Git\bin\bash.exe'
} else {
    Invoke-Stage 'fmt' $FmtLimit 'fmt --check'
    Invoke-Stage 'clippy' $BuildLimit 'clippy --locked -q --all-targets -- -D warnings'
    Invoke-Stage 'test' $BuildLimit $nextest
}
