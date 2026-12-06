# install.ps1: installs collab's latest release for Windows into
# %LOCALAPPDATA%\Programs\collab.
#   irm https://raw.githubusercontent.com/stoolap/collab/main/install.ps1 | iex
$ErrorActionPreference = 'Stop'
$target = switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { 'x86_64-pc-windows-msvc' }
    'ARM64' { 'aarch64-pc-windows-msvc' }
    default { Write-Error "collab has no Windows build for $env:PROCESSOR_ARCHITECTURE; build it with cargo install --git https://github.com/stoolap/collab" }
}
$dir = Join-Path $env:LOCALAPPDATA 'Programs\collab'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
# to a file first: a failed download stops here with its own error
$zip = Join-Path ([IO.Path]::GetTempPath()) "collab-$PID.zip"
try {
    Invoke-WebRequest -UseBasicParsing -OutFile $zip "https://github.com/stoolap/collab/releases/latest/download/collab-$target.zip"
    Expand-Archive -Force -Path $zip -DestinationPath $dir
} finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $zip
}
Write-Output "collab installed: $dir\collab.exe"
if (($env:PATH -split ';') -notcontains $dir) {
    Write-Output "$dir is not on PATH: add it with"
    Write-Output "  [Environment]::SetEnvironmentVariable('PATH', `"$dir;`" + [Environment]::GetEnvironmentVariable('PATH', 'User'), 'User')"
}
