#Requires -Version 7.0
<#
.SYNOPSIS
    RFC 6238 TOTP codes from an otpauth:// URI, with a self-test.

.DESCRIPTION
    Dot-source this file to get the functions, or run it with -SelfTest to check the
    implementation against the test vectors of RFC 6238, appendix B.

    Sources:
      RFC 6238 (TOTP):            https://www.rfc-editor.org/rfc/rfc6238
      RFC 4226 (HOTP, truncation): https://www.rfc-editor.org/rfc/rfc4226
      RFC 4648 (Base32):           https://www.rfc-editor.org/rfc/rfc4648
      Key URI format (otpauth):    https://github.com/google/google-authenticator/wiki/Key-Uri-Format

    Never print the secret or a code. Callers mask derived values with ::add-mask::.

.EXAMPLE
    pwsh .github/scripts/codesign/Totp.ps1 -SelfTest
#>
[CmdletBinding()]
param(
    [switch] $SelfTest
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function ConvertFrom-Base32 {
    <# Decodes RFC 4648 Base32 (case-insensitive, padding and spaces optional). #>
    [CmdletBinding()]
    [OutputType([byte[]])]
    param([Parameter(Mandatory)] [string] $Text)

    $alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
    $clean = ($Text -replace '[\s=]', '').ToUpperInvariant()
    if ($clean.Length -eq 0) { throw 'The TOTP secret is empty.' }
    $bytes = [System.Collections.Generic.List[byte]]::new()
    $buffer = 0
    $bits = 0
    foreach ($ch in $clean.ToCharArray()) {
        $value = $alphabet.IndexOf($ch)
        if ($value -lt 0) { throw 'The TOTP secret is not valid Base32.' }
        $buffer = (($buffer -shl 5) -bor $value) -band 0xFFFF
        $bits += 5
        if ($bits -ge 8) {
            $bits -= 8
            $bytes.Add([byte](($buffer -shr $bits) -band 0xFF))
        }
    }
    return , $bytes.ToArray()
}

function ConvertFrom-OtpAuthUri {
    <#
    .SYNOPSIS
        Parses otpauth://totp/LABEL?secret=...&algorithm=...&digits=...&period=...
        Defaults per the key URI format: SHA1, 6 digits, 30 seconds.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)] [string] $Uri)

    $u = $null
    if (-not [System.Uri]::TryCreate($Uri.Trim(), [System.UriKind]::Absolute, [ref] $u) -or
        $u.Scheme -ne 'otpauth') {
        throw 'Not an otpauth:// URI.'
    }
    if ($u.Host -ne 'totp') { throw 'Only otpauth://totp/ URIs are supported.' }

    $query = @{}
    foreach ($pair in $u.Query.TrimStart('?').Split('&', [System.StringSplitOptions]::RemoveEmptyEntries)) {
        $kv = $pair.Split('=', 2)
        $key = [System.Uri]::UnescapeDataString($kv[0]).ToLowerInvariant()
        $query[$key] = if ($kv.Count -eq 2) { [System.Uri]::UnescapeDataString($kv[1]) } else { '' }
    }
    if (-not $query.ContainsKey('secret')) { throw 'The otpauth URI has no secret.' }

    $algorithm = if ($query.ContainsKey('algorithm')) { $query['algorithm'].ToUpperInvariant() } else { 'SHA1' }
    if ($algorithm -notin 'SHA1', 'SHA256', 'SHA512') { throw "Unsupported TOTP algorithm: $algorithm" }

    $digits = 6
    if ($query.ContainsKey('digits') -and -not [int]::TryParse($query['digits'], [ref] $digits)) {
        throw 'The otpauth digits value is not a number.'
    }
    if ($digits -notin 6, 7, 8) { throw "Unsupported number of TOTP digits: $digits" }

    $period = 30
    if ($query.ContainsKey('period') -and -not [int]::TryParse($query['period'], [ref] $period)) {
        throw 'The otpauth period value is not a number.'
    }
    if ($period -lt 1 -or $period -gt 300) { throw "Unsupported TOTP period: $period" }

    [pscustomobject]@{
        Secret    = ConvertFrom-Base32 -Text $query['secret']
        Algorithm = $algorithm
        Digits    = $digits
        Period    = $period
    }
}

function Get-TotpCode {
    <# RFC 6238 code for a key, at a Unix time (default: now). #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)] [byte[]] $Secret,
        [ValidateSet('SHA1', 'SHA256', 'SHA512')] [string] $Algorithm = 'SHA1',
        [ValidateRange(6, 8)] [int] $Digits = 6,
        [ValidateRange(1, 300)] [int] $Period = 30,
        [long] $UnixTime = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    )

    $counter = [long][Math]::Floor($UnixTime / $Period)
    $message = [byte[]]::new(8)
    for ($i = 7; $i -ge 0; $i--) {
        $message[$i] = [byte]($counter -band 0xFF)
        $counter = $counter -shr 8
    }
    $hmac = switch ($Algorithm) {
        'SHA1' { [System.Security.Cryptography.HMACSHA1]::new($Secret) }
        'SHA256' { [System.Security.Cryptography.HMACSHA256]::new($Secret) }
        'SHA512' { [System.Security.Cryptography.HMACSHA512]::new($Secret) }
    }
    try {
        $hash = $hmac.ComputeHash($message)
    } finally {
        $hmac.Dispose()
    }
    # Dynamic truncation, RFC 4226 section 5.3.
    $offset = $hash[$hash.Length - 1] -band 0x0F
    $binary = (($hash[$offset] -band 0x7F) -shl 24) -bor
              (($hash[$offset + 1] -band 0xFF) -shl 16) -bor
              (($hash[$offset + 2] -band 0xFF) -shl 8) -bor
              ($hash[$offset + 3] -band 0xFF)
    $code = $binary % [long][Math]::Pow(10, $Digits)
    return $code.ToString().PadLeft($Digits, '0')
}

function Get-TotpFromUri {
    <# Current code for an otpauth URI. #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)] [string] $Uri,
        [long] $UnixTime = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    )
    $p = ConvertFrom-OtpAuthUri -Uri $Uri
    Get-TotpCode -Secret $p.Secret -Algorithm $p.Algorithm -Digits $p.Digits -Period $p.Period -UnixTime $UnixTime
}

function Invoke-TotpSelfTest {
    <# RFC 6238 appendix B vectors (8 digits, 30 s), plus URI parsing. Throws on failure. #>
    [CmdletBinding()]
    param()

    $ascii = [System.Text.Encoding]::ASCII
    $seeds = @{
        SHA1   = $ascii.GetBytes('12345678901234567890')
        SHA256 = $ascii.GetBytes('12345678901234567890123456789012')
        SHA512 = $ascii.GetBytes('1234567890123456789012345678901234567890123456789012345678901234')
    }
    $vectors = @(
        @(59, '94287082', '46119246', '90693936'),
        @(1111111109, '07081804', '68084774', '25091201'),
        @(1111111111, '14050471', '67062674', '99943326'),
        @(1234567890, '89005924', '91819424', '93441116'),
        @(2000000000, '69279037', '90698825', '38618901'),
        @(20000000000, '65353130', '77737706', '47863826')
    )
    $failures = 0
    $count = 0
    foreach ($v in $vectors) {
        $i = 1
        foreach ($alg in 'SHA1', 'SHA256', 'SHA512') {
            $got = Get-TotpCode -Secret $seeds[$alg] -Algorithm $alg -Digits 8 -Period 30 -UnixTime $v[0]
            $count++
            if ($got -ne $v[$i]) {
                $failures++
                Write-Output "FAIL $alg t=$($v[0]): expected $($v[$i]), got $got"
            }
            $i++
        }
    }

    # The same SHA1 seed through an otpauth URI (Base32 of the ASCII seed, no padding).
    $uri = 'otpauth://totp/Example:test%40example.invalid?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Example&algorithm=SHA1&digits=8&period=30'
    $count++
    if ((Get-TotpFromUri -Uri $uri -UnixTime 59) -ne '94287082') {
        $failures++
        Write-Output 'FAIL otpauth URI parsing'
    }
    # Defaults: 6 digits; the 6-digit code is the last 6 digits of the 8-digit one.
    $count++
    if ((Get-TotpFromUri -Uri 'otpauth://totp/x?secret=gezdgnbvgy3tqojqgezdgnbvgy3tqojq' -UnixTime 59) -ne '287082') {
        $failures++
        Write-Output 'FAIL otpauth defaults'
    }
    # Rejects what it cannot handle.
    foreach ($bad in 'https://example.invalid/', 'otpauth://hotp/x?secret=GEZDGNBV', 'otpauth://totp/x?issuer=y',
        'otpauth://totp/x?secret=GEZ1', 'otpauth://totp/x?secret=GEZDGNBV&algorithm=MD5') {
        $count++
        $threw = $false
        try { $null = ConvertFrom-OtpAuthUri -Uri $bad } catch { $threw = $true }
        if (-not $threw) {
            $failures++
            Write-Output "FAIL accepted an invalid URI (case $count)"
        }
    }

    if ($failures -gt 0) { throw "TOTP self-test: $failures of $count checks failed." }
    Write-Output "TOTP self-test: all $count checks passed."
}

if ($SelfTest) {
    Invoke-TotpSelfTest
}
