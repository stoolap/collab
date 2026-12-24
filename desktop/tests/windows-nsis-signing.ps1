# Run on Windows with a real unsigned stage and the verified portable NSIS toolset.
# The test uses a fake SignTool. It does not need a certificate or a TSA.
param(
    [Parameter(Mandatory)] [string] $StageDirectory,
    [Parameter(Mandatory)] [string] $NsisDirectory
)
$ErrorActionPreference = 'Stop'
$package = Join-Path (Split-Path -Parent $PSScriptRoot) 'package'
$trial = Join-Path ([IO.Path]::GetTempPath()) ('collab-nsis-signing-' + [guid]::NewGuid())
$null = New-Item -ItemType Directory -Path $trial
try {
    foreach ($name in 'sign-windows-nsis.ps1', 'sign-uninstaller.nsh', 'notices.nsh', 'package-lock.nsh') {
        Copy-Item -LiteralPath (Join-Path $package $name) -Destination $trial
    }
    $env:COLLAB_TEST_SIGNLOG = Join-Path $trial 'sign.log'
    $env:COLLAB_TEST_SIGNER = Join-Path $trial 'fake signer.exe'
    Add-Type -OutputAssembly $env:COLLAB_TEST_SIGNER -OutputType ConsoleApplication -TypeDefinition @'
using System;
using System.IO;
class FakeSignTool {
    static int Main(string[] args) {
        if (args.Length != 10 || args[0] != "sign" || args[7] != "/td" || args[8] != "SHA256") return 2;
        string file = Path.GetFileName(args[9]);
        if (file.EndsWith(".tmp", StringComparison.OrdinalIgnoreCase)) file = "uninstaller";
        File.AppendAllText(Environment.GetEnvironmentVariable("COLLAB_TEST_SIGNLOG"), file + "\n");
        return file == "uninstaller" && Environment.GetEnvironmentVariable("COLLAB_TEST_FAIL_UNINSTALLER") == "1" ? 7 : 0;
    }
}
'@
    Set-Content -Encoding ASCII -LiteralPath (Join-Path $trial 'windows-authenticode.ps1') -Value @'
function Get-WindowsSigner {
    Add-Content -LiteralPath $env:COLLAB_TEST_SIGNLOG -Value 'signer'
    @{ Tool = $env:COLLAB_TEST_SIGNER; Thumbprint = 'fake-thumbprint' }
}
function Sign-ReleaseFile([string] $File, [hashtable] $Signer) {
    & $Signer.Tool sign /sha1 $Signer.Thumbprint /fd SHA256 /tr http://time.certum.pl /td SHA256 $File
    if ($LASTEXITCODE -ne 0) { throw 'Fake SignTool failed.' }
}
'@
    $sign = Join-Path $trial 'sign-windows-nsis.ps1'
    function Run-Case([string] $Name, [scriptblock] $Change, [string] $ErrorText, [string] $Order) {
        if (Test-Path -LiteralPath $env:COLLAB_TEST_SIGNLOG) { Remove-Item -LiteralPath $env:COLLAB_TEST_SIGNLOG }
        $stage = Join-Path $trial $Name
        Copy-Item -Recurse -LiteralPath $StageDirectory -Destination $stage
        & $Change $stage
        # Use fresh transport hashes even when the source has been modified.
        $hashes = @{}
        foreach ($entry in Get-ChildItem -LiteralPath $stage) { $hashes[$entry.Name] = (Get-FileHash -LiteralPath $entry.FullName).Hash }
        $result = ''
        try { & $sign -StageDirectory $stage -Hashes (ConvertTo-Json -Compress $hashes) -NsisDirectory $NsisDirectory }
        catch { $result = $_.Exception.Message }
        if ($result -cne $ErrorText) { throw "Unexpected result for $Name`: $result" }
        $logged = ''
        if (Test-Path -LiteralPath $env:COLLAB_TEST_SIGNLOG) { $logged = @(Get-Content -LiteralPath $env:COLLAB_TEST_SIGNLOG) -join ',' }
        if ($logged -cne $Order) { throw "Unexpected signing order for $Name`: $logged" }
    }

    Run-Case 'missing-hook' {
        param($stage)
        $file = Join-Path $stage 'installer.nsi'
        $text = [IO.File]::ReadAllText($file)
        [IO.File]::WriteAllText($file, $text.Substring($text.IndexOf("`n") + 1))
    } 'The NSIS program does not include the uninstaller signing hook.' ''
    Run-Case 'tampered-include' {
        param($stage)
        [IO.File]::AppendAllText((Join-Path $stage 'utils.nsh'), "`n!system `"unused`"")
    } 'The NSIS include does not match its trusted copy: utils.nsh.' ''
    Run-Case 'success' {
        param($stage)
        $file = Join-Path $stage 'installer.nsi'
        $text = [IO.File]::ReadAllText($file).Replace("`r`n", "`n")
        $binDir = '    CreateDirectory "$INSTDIR\bin"'
        $rootDir = '    CreateDirectory "$INSTDIR\"'
        [IO.File]::WriteAllText($file, $text.Replace("$binDir`n$rootDir`n", "$rootDir`n$binDir`n"))
    } '' 'signer,collab-desktop.exe,collab.exe,uninstaller,nsis-output.exe'
    $env:COLLAB_TEST_FAIL_UNINSTALLER = '1'
    Run-Case 'failed-uninstaller' {} 'Could not assemble the signed NSIS installer.' 'signer,collab-desktop.exe,collab.exe,uninstaller'
    'Trusted NSIS inputs, signing order, and failed finalizer tests passed.'
} finally {
    Remove-Item Env:COLLAB_TEST_SIGNLOG, Env:COLLAB_TEST_SIGNER, Env:COLLAB_TEST_FAIL_UNINSTALLER -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $trial -Recurse -Force
}
