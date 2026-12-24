function Assert-SimplySignRunner {
    if ($env:RUNNER_OS -cne 'Windows' -or $env:RUNNER_ARCH -cne 'X64' -or
        $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
        ($env:GITHUB_REF -cne 'refs/heads/main' -and $env:GITHUB_REF -cnotlike 'refs/tags/v*')) {
        throw 'SimplySign requires a GitHub-hosted Windows x64 release or rehearsal runner.'
    }
}

function Get-SimplySignPath {
    Join-Path $env:ProgramFiles 'Certum/SimplySign Desktop/SimplySignDesktop.exe'
}

function Build-SimplySignMenu {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or !$vs) { throw 'MSVC is not available for the SimplySign menu check.' }
    Import-Module (Join-Path $vs 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
    Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
    Push-Location -LiteralPath $env:RUNNER_TEMP
    try {
        & cl.exe /nologo /EHsc /std:c++17 /W4 /WX /O2 /Fe:simplysign-menu.exe "$PSScriptRoot/simplysign-menu.cpp" `
            Ole32.lib OleAut32.lib User32.lib Uiautomationcore.lib
        if ($LASTEXITCODE -ne 0) { throw 'The SimplySign menu check did not build.' }
    } finally { Pop-Location }
}

function Assert-SimplySignFile([string] $Path, [string] $Hash, [string] $Publisher) {
    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Hash) {
        throw 'The pinned SimplySign file hash did not match.'
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne 'Valid' -or (Get-CertHash $signature.SignerCertificate) -ne $Publisher) {
        throw 'The pinned SimplySign publisher did not match.'
    }
}

function Assert-SimplySignClient([string] $Path) {
    Assert-SimplySignFile $Path 'a370819b901318dda6dcc01f3e8734cbbcee215f897363ad19a2f399805d7666' `
        'f622579ba738b384dcdc8db15756e454161e206fca4a2a493fac7a94510bb870'
}

function Get-PrivateCodeSigningCertificates {
    Get-ChildItem Cert:/CurrentUser/My, Cert:/LocalMachine/My -CodeSigningCert | Where-Object HasPrivateKey
}

function Invoke-SimplySignMenu([string] $Mode, $Client) {
    if ($Client.HasExited) { throw 'The verified SimplySign process ended before its menu check.' }
    $tool = Join-Path $env:RUNNER_TEMP 'simplysign-menu.exe'
    $check = Start-Process -FilePath $tool -ArgumentList $Mode, $Client.Id -NoNewWindow -PassThru
    try {
        if (!$check.WaitForExit(15000)) {
            $check.Kill()
            throw 'The SimplySign menu check timed out.'
        }
        switch ($check.ExitCode) {
            0 { if (!$Client.HasExited) { return } }
            2 { throw 'No unique SimplySign context menu owned by the verified client was found.' }
            3 { throw 'The verified SimplySign menu did not show the expected action and invoke pattern.' }
            4 { throw 'The verified SimplySign Disconnect action could not be invoked.' }
        }
        throw 'The SimplySign menu check could not complete.'
    } finally { $check.Dispose() }
}

function Close-SimplySignClient([switch] $Discover) {
    $path = Get-SimplySignPath
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $clients = @(Get-Process -Name SimplySignDesktop -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $path -and $_.SessionId -eq $session })
    try {
        if ($clients.Count -ne 1) { throw 'The SimplySign menu check requires one client in this session.' }
        Assert-SimplySignClient $path
        $null = $clients[0].Handle
        if (!$Discover) { Invoke-SimplySignMenu 'Disconnect' $clients[0] }
        Invoke-SimplySignMenu 'Confirm' $clients[0]
        if ($Discover) { 'The verified SimplySign Connect menu item supports Invoke. It was not invoked.' }
        else { 'SimplySign confirmed the local disconnected state.' }
    } finally {
        $clients | Where-Object { !$_.HasExited } | Stop-Process -PassThru | Wait-Process -Timeout 10
    }
}
