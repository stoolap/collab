function Read-TotpSeed([string] $InputSeed) {
    $options = @{ Algorithm = 'SHA1'; Digits = 6; Period = 30 }
    if ($InputSeed -clike 'otpauth://*') {
        $uri = $null
        if (![Uri]::TryCreate($InputSeed, [UriKind]::Absolute, [ref] $uri) -or
            $uri.Host -cne 'totp' -or !$uri.Query -or $uri.Fragment -or $uri.UserInfo -or $uri.Port -ne -1) {
            throw 'Invalid TOTP configuration.'
        }
        $parts = @{}
        foreach ($part in $uri.Query.Substring(1).Split('&')) {
            $pair = $part.Split('=', 2)
            if ($pair.Count -ne 2 -or $parts.ContainsKey($pair[0])) { throw 'Invalid TOTP configuration.' }
            $parts[$pair[0]] = [Uri]::UnescapeDataString($pair[1])
        }
        $InputSeed = $parts.secret
        if ($parts.ContainsKey('algorithm')) { $options.Algorithm = $parts.algorithm }
        if ($parts.ContainsKey('digits')) { $options.Digits = $parts.digits }
        if ($parts.ContainsKey('period')) { $options.Period = $parts.period }
    }
    if ($InputSeed -notmatch '\A[A-Z2-7]{16,256}={0,6}\z' -or
        $options.Algorithm -notmatch '\A(SHA1|SHA256|SHA512)\z' -or
        $options.Digits -notmatch '\A[68]\z' -or
        $options.Period -notmatch '\A[1-9][0-9]{1,2}\z' -or [int] $options.Period -gt 300) {
        throw 'Invalid TOTP configuration.'
    }

    $alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
    $bits = 0
    $buffer = 0
    $bytes = [Collections.Generic.List[byte]]::new()
    foreach ($digit in $InputSeed.TrimEnd('=').ToUpperInvariant().ToCharArray()) {
        $buffer = ($buffer -shl 5) -bor $alphabet.IndexOf($digit)
        $bits += 5
        if ($bits -ge 8) {
            $bits -= 8
            $bytes.Add([byte] ($buffer -shr $bits))
            $buffer = $buffer -band ((1 -shl $bits) - 1)
        }
    }
    if ($bits -ge 5 -or $buffer -ne 0) { throw 'Invalid TOTP configuration.' }
    $options.Key = $bytes.ToArray()
    $options.Period = [int] $options.Period
    $options.Digits = [int] $options.Digits
    $options
}

function Get-TotpCode([hashtable] $Seed, [long] $Timestamp) {
    $counter = [BitConverter]::GetBytes([long] [Math]::Floor($Timestamp / $Seed.Period))
    if ([BitConverter]::IsLittleEndian) { [Array]::Reverse($counter) }
    $mac = switch ($Seed.Algorithm) {
        SHA1 { [Security.Cryptography.HMACSHA1]::new([byte[]] $Seed.Key) }
        SHA256 { [Security.Cryptography.HMACSHA256]::new([byte[]] $Seed.Key) }
        SHA512 { [Security.Cryptography.HMACSHA512]::new([byte[]] $Seed.Key) }
    }
    try { $hash = $mac.ComputeHash($counter) }
    finally { $mac.Dispose() }
    $offset = $hash[-1] -band 15
    $number = (($hash[$offset] -band 127) * 16777216) + ($hash[$offset + 1] * 65536) +
        ($hash[$offset + 2] * 256) + $hash[$offset + 3]
    ($number % [int] [Math]::Pow(10, $Seed.Digits)).ToString("D$($Seed.Digits)")
}
