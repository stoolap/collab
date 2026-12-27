# Run by tests/remote-package.sh on Windows. Builds the source in the trial
# folder with the kept cache and puts the package in the trial's `package`.
# The last line is "package ready" when it passed.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$limit = 8000
# Fixed names, the same as in remote-package.sh: this script empties the cache
# folder, so no argument may name it.
$Trial = Join-Path $HOME 'collab-package-trial'
$Cache = Join-Path $HOME 'collab-package-cache'
[IO.File]::WriteAllText((Join-Path $Trial 'build.pid'), "$PID")

function Get-CacheSize {
    $bytes = (Get-ChildItem -LiteralPath $Cache -Recurse -File -Force | Measure-Object Length -Sum).Sum
    [int]($bytes / 1MB)
}

function Clear-Cache([string] $Reason) {
    Write-Output "cache: emptied, $Reason"
    Get-ChildItem -LiteralPath $Cache -Force | Where-Object Name -ne 'for-semih' | ForEach-Object {
        if ($_.PSIsContainer) {
            cmd.exe /d /c rmdir /s /q $_.FullName
            if ($LASTEXITCODE) { throw "Could not remove $($_.FullName)." }
        } else {
            Remove-Item -LiteralPath $_.FullName -Force
        }
    }
    if ((Get-CacheSize) -gt $limit) { Write-Output "cache: kept for-semih above the $limit MB limit" }
}

$toolchain = & rustc -V
if ($LASTEXITCODE) { throw 'Read the Rust version' }
$stamp = Join-Path $Cache 'rustc'
if (Test-Path -LiteralPath $Cache) {
    $size = Get-CacheSize
    if (-not (Test-Path -LiteralPath $stamp) -or [IO.File]::ReadAllText($stamp) -ne $toolchain) {
        Clear-Cache 'rustc changed'
    } elseif ($size -gt $limit) {
        Clear-Cache "$size MB is over the limit of $limit MB"
    }
}
$target = Join-Path $Cache 'target'
New-Item -ItemType Directory -Force -Path $target | Out-Null
[IO.File]::WriteAllText($stamp, $toolchain)

try {
    $bundler = Join-Path $Cache 'bundler'
    $env:PATH = (Join-Path $bundler 'node_modules\.bin') + ';' + $env:PATH
    $env:CARGO_HOME = Join-Path $Cache 'cargo'
    $env:npm_config_cache = Join-Path $Cache 'npm'
    Set-Location (Join-Path $Trial 'src')
    # package-windows.ps1 builds in desktop\target. A junction needs no extra right.
    New-Item -ItemType Junction -Path desktop\target -Target $target | Out-Null
    $script = [IO.File]::ReadAllText((Join-Path $Trial 'src\desktop\package\package-windows.ps1'))
    $tauri = [regex]::Match($script, "-ne 'tauri-cli ([0-9.]+)'").Groups[1].Value
    $found = if (Get-Command tauri -ErrorAction SilentlyContinue) { & tauri --version }
    if ($found -ne "tauri-cli $tauri") {
        & npm.cmd install --prefix $bundler --no-audit --no-fund --save-exact "@tauri-apps/cli@$tauri"
        if ($LASTEXITCODE) { throw 'Install the Tauri CLI' }
    }
    # An older version's installer must not pass for this one's.
    $bundle = 'desktop\target\windows\' + (& rustc --print host-tuple) + '\release\bundle'
    if (Test-Path -LiteralPath $bundle) { Remove-Item -LiteralPath $bundle -Recurse -Force }
    $licenses = Join-Path $Trial 'rust-licenses.txt'
    $packageArgs = if (Test-Path -PathType Leaf -LiteralPath $licenses) { @('-RustLicenses', $licenses) }
    powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File desktop\package\package-windows.ps1 @packageArgs
    if ($LASTEXITCODE) { throw 'Build the package' }
    New-Item -ItemType Directory -Path (Join-Path $Trial 'package') | Out-Null
    Copy-Item -Path "$bundle\nsis\*-setup.exe" -Destination (Join-Path $Trial 'package\Collab-setup.exe')
} finally {
    Write-Output "cache: $(Get-CacheSize) MB in $Cache, limit $limit MB"
}
Set-Location $HOME
Remove-Item -LiteralPath (Join-Path $Trial 'build.pid')
Write-Output 'package ready'
