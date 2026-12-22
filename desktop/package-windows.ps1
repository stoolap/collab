# Build an unsigned local NSIS installer, not a release artifact.
# Put @tauri-apps/cli 2.12.6 on PATH before running this script.
$ErrorActionPreference = 'Stop'

Push-Location -LiteralPath $PSScriptRoot
$previousTarget = $env:CARGO_TARGET_DIR
try {
    $version = & tauri --version
    if ($LASTEXITCODE -ne 0 -or $version -ne 'tauri-cli 2.12.6') {
        throw 'Install @tauri-apps/cli 2.12.6 and put tauri on PATH.'
    }
    $target = & rustc --print host-tuple
    if ($LASTEXITCODE -ne 0 -or $target -notlike '*-pc-windows-msvc') {
        throw 'Run this script with a native Windows MSVC Rust toolchain.'
    }
    $env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot 'target/windows'
    & cargo build --release --locked --target $target --manifest-path ../Cargo.toml --bin collab --features packaged-cli
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the Collab CLI.' }
    $messages = & cargo build --release --locked --target $target --bin collab-desktop --features packaged --message-format=json-render-diagnostics |
        ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the Collab desktop app.' }

    $app = $messages | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'collab-desktop' -and $_.executable }
    $build = $messages | Where-Object { $_.reason -eq 'build-script-executed' -and $_.package_id -eq $app.package_id }
    $icon = Join-Path $build.out_dir 'icon.ico'
    $noticeIcon = Join-Path $build.out_dir 'web\assets\icon-192.png'
    $release = Split-Path -Parent $app.executable
    $sidecars = New-Item -ItemType Directory -Force -Path (Join-Path $env:CARGO_TARGET_DIR 'sidecars')
    Copy-Item -LiteralPath (Join-Path $release 'collab.exe') -Destination (Join-Path $sidecars.FullName "collab-$target.exe")

    # Pass this only to the bundler. A plain Cargo build must not require the staged CLI.
    $config = Join-Path $env:CARGO_TARGET_DIR 'tauri-local-nsis.json'
    $json = @{
        mainBinaryName = 'collab-desktop'
        bundle = @{
            active = $true
            useLocalToolsDir = $true
            externalBin = @(Join-Path $sidecars.FullName 'collab')
            icon = @($icon)
            resources = @{ $noticeIcon = 'notice-icon.png' }
            windows = @{
                webviewInstallMode = @{ type = 'skip' }
                nsis = @{ installerIcon = $icon }
            }
        }
    } | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText($config, $json)
    & tauri bundle --config $config --target $target --bundles nsis --ci --no-sign --no-binary-patching
    if ($LASTEXITCODE -ne 0) { throw 'Could not bundle the local NSIS installer.' }
} finally {
    $env:CARGO_TARGET_DIR = $previousTarget
    Pop-Location
}
