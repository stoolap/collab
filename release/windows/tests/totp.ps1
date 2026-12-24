$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../totp.ps1"

# RFC 6238, Appendix B. These are public test keys, not account credentials.
$keys = @{
    SHA1 = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ'
    SHA256 = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA===='
    SHA512 = 'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNA='
}
$vectors = @(
    @(59, '94287082', '46119246', '90693936'),
    @(1111111109, '07081804', '68084774', '25091201'),
    @(1111111111, '14050471', '67062674', '99943326'),
    @(1234567890, '89005924', '91819424', '93441116'),
    @(2000000000, '69279037', '90698825', '38618901'),
    @(20000000000, '65353130', '77737706', '47863826')
)
$algorithms = 'SHA1', 'SHA256', 'SHA512'
for ($i = 0; $i -lt $algorithms.Count; $i++) {
    $algorithm = $algorithms[$i]
    $seed = Read-TotpSeed "otpauth://totp/test?secret=$($keys[$algorithm])&digits=8&algorithm=$algorithm"
    foreach ($vector in $vectors) {
        if ((Get-TotpCode $seed $vector[0]) -cne $vector[$i + 1]) { throw 'RFC 6238 vector failed.' }
    }
}
if ((Get-TotpCode (Read-TotpSeed $keys.SHA1.ToLowerInvariant()) 59) -cne '287082' -or
    (Get-TotpCode (Read-TotpSeed "otpauth://totp/test?secret=$($keys.SHA1)&period=60") 119) -cne '287082') {
    throw 'TOTP defaults or period override failed.'
}
foreach ($bad in 'abc', "otpauth://hotp/test?secret=$($keys.SHA1)",
    "otpauth://totp/test?secret=$($keys.SHA1)&period=0", "otpauth://totp/test?secret=$($keys.SHA1)&secret=abc") {
    $rejected = $false
    try { $null = Read-TotpSeed $bad }
    catch { $rejected = $_.Exception.Message -ceq 'Invalid TOTP configuration.' }
    if (!$rejected) { throw 'Invalid TOTP configuration did not fail safely.' }
}
'TOTP test vectors and invalid configurations passed.'
