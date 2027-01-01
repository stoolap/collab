# install.ps1: installs collab's latest release for Windows into
# %LOCALAPPDATA%\Programs\collab.
#   irm https://cllb.sh/install.ps1 | iex
# The script on main must work with the latest published release.
$ErrorActionPreference = 'Stop'
$target = switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { 'x86_64-pc-windows-msvc' }
    'ARM64' { 'aarch64-pc-windows-msvc' }
    default { Write-Error "collab has no Windows build for $env:PROCESSOR_ARCHITECTURE; build it with cargo install --git https://github.com/stoolap/collab" }
}
$name = "collab-$target.zip"
# the latest release's asset and the sha256 GitHub computed for it, as
# collab update checks it
$release = Invoke-RestMethod -UseBasicParsing 'https://api.github.com/repos/stoolap/collab/releases/latest'
$asset = $release.assets | Where-Object { $_.name -eq $name } | Select-Object -First 1
if (-not $asset -or "$($asset.digest)" -notmatch '^sha256:([0-9a-f]{64})$') {
    Write-Error "GitHub gives no sha256 for $name in the latest release"
}
$want = $Matches[1]
$dir = Join-Path $env:LOCALAPPDATA 'Programs\collab'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
# to a file first: a failed download stops here with its own error
$zip = Join-Path ([IO.Path]::GetTempPath()) "collab-$PID.zip"
try {
    Invoke-WebRequest -UseBasicParsing -OutFile $zip $asset.browser_download_url
    $got = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLowerInvariant()
    if ($got -ne $want) {
        Write-Error "the download's sha256 is $got, GitHub gives ${want}: nothing installed"
    }
    Expand-Archive -Force -Path $zip -DestinationPath $dir
} finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $zip
}
Write-Output "collab installed: $dir\collab.exe"
if (($env:PATH -split ';') -notcontains $dir) {
    Write-Output "$dir is not on PATH: add it with"
    Write-Output "  [Environment]::SetEnvironmentVariable('PATH', `"$dir;`" + [Environment]::GetEnvironmentVariable('PATH', 'User'), 'User')"
}
