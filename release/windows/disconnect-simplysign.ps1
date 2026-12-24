param([switch] $Discover)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../../desktop/package/windows-authenticode.ps1"
. "$PSScriptRoot/simplysign.ps1"
Assert-SimplySignRunner
if ($env:CERTUM_ACCOUNT -or $env:CERTUM_TOTP_SEED) { throw 'Do not give secrets to the SimplySign menu check.' }

function Write-SimplySignKeyInventory {
    # Read the public provider name from the certificate context, without acquiring a key.
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class SigningKeyMetadata {
    [DllImport("crypt32.dll")]
    private static extern bool CertGetCertificateContextProperty(IntPtr cert, uint property, IntPtr buffer, ref uint size);

    public static bool IsSimplySignProvider(IntPtr cert) {
        const uint KeyProviderInfo = 2;
        uint size = 0;
        if (!CertGetCertificateContextProperty(cert, KeyProviderInfo, IntPtr.Zero, ref size)) return false;
        IntPtr buffer = Marshal.AllocHGlobal(checked((int)size));
        try {
            if (!CertGetCertificateContextProperty(cert, KeyProviderInfo, buffer, ref size) || size < 2 * IntPtr.Size)
                return false;
            return Marshal.PtrToStringUni(Marshal.ReadIntPtr(buffer, IntPtr.Size)) == "SimplySign CSP";
        } finally { Marshal.FreeHGlobal(buffer); }
    }
}
'@
    foreach ($store in 'CurrentUser', 'LocalMachine') {
        $certs = @(Get-ChildItem "Cert:/$store/My" -CodeSigningCert | Where-Object HasPrivateKey)
        "${store}/My code-signing certificates marked HasPrivateKey: $($certs.Count)."
        foreach ($cert in $certs) {
            $expected = (Get-CertHash $cert) -eq $env:WINDOWS_SIGNER_SHA256
            $provider = if ([SigningKeyMetadata]::IsSimplySignProvider($cert.Handle)) { 'SimplySign CSP' } else { 'other or unavailable' }
            "${store}/My expected signer: $expected; provider: $provider."
        }
    }
}

try {
    Close-SimplySignClient -Discover:$Discover
} finally {
    if (!$Discover) {
        try { Write-SimplySignKeyInventory }
        catch { Write-Warning 'Code-signing certificate metadata could not be read.' }
    }
}
