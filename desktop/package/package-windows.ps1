# Build an unsigned local NSIS installer, not a release artifact.
# Put @tauri-apps/cli 2.12.6 on PATH before running this script.
param([string] $StageDirectory, [string] $RustLicenses)

$ErrorActionPreference = 'Stop'

if ($StageDirectory) {
    $StageDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($StageDirectory)
    if (Test-Path -LiteralPath $StageDirectory) { throw 'The NSIS stage directory must not exist.' }
}
if ($RustLicenses) {
    $RustLicenses = (Get-Item -LiteralPath $RustLicenses).FullName
}

$desktop = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $desktop
$previousTarget = $env:CARGO_TARGET_DIR
$previousPage = $env:COLLAB_WEB_PACKAGE
try {
    $version = & tauri --version
    if ($LASTEXITCODE -ne 0 -or $version -ne 'tauri-cli 2.12.6') {
        throw 'Install @tauri-apps/cli 2.12.6 and put tauri on PATH.'
    }
    $target = & rustc --print host-tuple
    if ($LASTEXITCODE -ne 0 -or $target -notlike '*-pc-windows-msvc') {
        throw 'Run this script with a native Windows MSVC Rust toolchain.'
    }
    if ($StageDirectory -and $target -notin 'x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc') {
        throw 'The release stage supports only Windows x64 and ARM64.'
    }
    $env:CARGO_TARGET_DIR = Join-Path $desktop 'target/windows'
    $messages = & cargo build --release --locked --target $target --bin collab-desktop --features packaged --message-format=json-render-diagnostics |
        ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the Collab desktop app.' }

    $app = $messages | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'collab-desktop' -and $_.executable }
    $build = $messages | Where-Object { $_.reason -eq 'build-script-executed' -and $_.package_id -eq $app.package_id }
    $icon = Join-Path $build.out_dir 'icon.ico'
    $noticeIcon = Join-Path $build.out_dir 'notice-icon.png'
    $release = Split-Path -Parent $app.executable
    $licenses = Join-Path $release 'rust-licenses.txt'
    if ($RustLicenses) {
        Copy-Item -LiteralPath $RustLicenses -Destination $licenses
    } else {
        & python.exe ../release/rust_licenses.py --desktop $target --output $licenses
        if ($LASTEXITCODE -ne 0) { throw 'Could not make the desktop Rust licence file.' }
    }
    if (!(Test-Path -PathType Leaf -LiteralPath $licenses) -or !(Get-Item -LiteralPath $licenses).Length) {
        throw 'The desktop Rust licence file is missing or empty.'
    }

    # The CLI embeds the page that the desktop build made, so the package holds one version of it.
    $env:COLLAB_WEB_PACKAGE = Join-Path $build.out_dir 'web'
    if (-not (Test-Path -LiteralPath (Join-Path $env:COLLAB_WEB_PACKAGE 'SHA256SUMS'))) {
        throw 'The desktop build made no Web page for the CLI.'
    }
    & cargo build --release --locked --target $target --manifest-path ../Cargo.toml --bin collab --features 'packaged-cli,embedded-web'
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the Collab CLI.' }
    $cli = Join-Path $release 'collab.exe'
    if ($env:COLLAB_PACKAGE_SMOKE -ne '0') {
        # Git for Windows brings the shell for this check. Its bash.exe is not on PATH.
        $bash = Join-Path (& git --exec-path) '../../../bin/bash.exe'
        if (-not (Test-Path -LiteralPath $bash)) { throw 'Install Git for Windows. The package check needs its Git Bash.' }
        & $bash ../tests/release-smoke.sh $cli.Replace('\', '/') $env:COLLAB_WEB_PACKAGE.Replace('\', '/')
        if ($LASTEXITCODE -ne 0) { throw 'The packaged CLI failed its check.' }
    }

    # Pass this only to the bundler. A plain Cargo build must not require the staged CLI.
    $config = Join-Path $env:CARGO_TARGET_DIR 'tauri-local-nsis.json'
    $json = @{
        mainBinaryName = 'collab-desktop'
        bundle = @{
            active = $true
            createUpdaterArtifacts = $false
            useLocalToolsDir = $true
            icon = @($icon)
            # The CLI's own folder goes on PATH. externalBin would put it beside the app.
            resources = @{ $cli = 'bin/collab.exe'; $noticeIcon = 'notice-icon.png'; $licenses = 'rust-licenses.txt' }
            windows = @{
                webviewInstallMode = @{ type = 'skip' }
                nsis = @{ installerIcon = $icon }
            }
        }
    } | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText($config, $json)
    & tauri bundle --config $config --target $target --bundles nsis --ci --no-sign --no-binary-patching
    if ($LASTEXITCODE -ne 0) { throw 'Could not bundle the local NSIS installer.' }
    if ($StageDirectory) {
        $arch = if ($target -eq 'aarch64-pc-windows-msvc') { 'arm64' } else { 'x64' }
        & "$PSScriptRoot/stage-windows-nsis.ps1" -Generated (Join-Path $release "nsis/$arch") `
            -Desktop $app.executable -Cli $cli -Icon $icon -NoticeIcon $noticeIcon -RustLicenses $licenses -Output $StageDirectory
    }
} finally {
    $env:CARGO_TARGET_DIR = $previousTarget
    $env:COLLAB_WEB_PACKAGE = $previousPage
    Pop-Location
}
