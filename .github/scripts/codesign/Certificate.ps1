#Requires -Version 7.0
<#
.SYNOPSIS
    Helpers for the committed code-signing certificate and for checking Authenticode
    signatures against it. Dot-source this file.

.DESCRIPTION
    The certificate in docs/codesign/ is public; its thumbprints are not secrets. Everything
    that has to match the certificate (the certificate signtool picks, the signer of a signed
    exe) is derived from that one file, so there is no thumbprint to keep in sync elsewhere.

    Functions:
      Get-PinnedCertificate      Load the PEM and return the certificate, SHA-1 and SHA-256.
      Get-AuthenticodeTimestamp  Read the RFC 3161 timestamp token from a signed PE file.
      Find-SignTool              Newest signtool.exe of the Windows SDK, or $null.
      Assert-PinnedSignature     Fail unless a file is validly signed with the pinned
                                 certificate and carries an RFC 3161 timestamp.

    Sources: see docs/CODESIGNING.md ("Sources").
#>

Set-StrictMode -Version Latest

# Code Signing extended key usage.
$script:CodeSigningEku = '1.3.6.1.5.5.7.3.3'
# szOID_RFC3161_counterSign: the unsigned attribute that holds an RFC 3161 timestamp token in
# an Authenticode signature (signtool /tr). The older Authenticode timestamp (/t) is a PKCS #9
# countersignature instead and does not count.
$script:Rfc3161CounterSignOid = '1.3.6.1.4.1.311.3.3.1'

function Get-PinnedCertificate {
    <#
    .SYNOPSIS
        Loads exactly one certificate from a PEM file and returns it with its fingerprints.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)] [string] $Path)

    $pem = Get-Content -LiteralPath $Path -Raw
    if ($pem -match 'PRIVATE KEY') { throw "$Path must hold only the public certificate." }
    $count = ([regex]::Matches($pem, '-----BEGIN CERTIFICATE-----')).Count
    if ($count -ne 1) { throw "$Path must hold exactly one certificate (found $count)." }
    $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::CreateFromPem($pem)
    $eku = $cert.Extensions |
        Where-Object { $_ -is [Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension] } |
        Select-Object -First 1
    if (-not $eku -or -not ($eku.EnhancedKeyUsages | Where-Object Value -EQ $script:CodeSigningEku)) {
        throw "$Path is not a code-signing certificate."
    }
    [pscustomobject]@{
        Certificate = $cert
        Sha1        = $cert.Thumbprint.ToUpperInvariant()
        Sha256      = $cert.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256).ToUpperInvariant()
    }
}

function Get-AuthenticodeTimestamp {
    <#
    .SYNOPSIS
        Returns the RFC 3161 timestamp token of the first signature in a PE file, or $null.

    .DESCRIPTION
        Reads the PE certificate table (data directory 4, a file offset), decodes the
        PKCS #7 SignedData in its first WIN_CERTIFICATE entry and looks for the RFC 3161
        countersignature attribute.
    #>
    [CmdletBinding()]
    [OutputType([Security.Cryptography.Pkcs.Rfc3161TimestampToken])]
    param([Parameter(Mandatory)] [string] $Path)

    Add-Type -AssemblyName System.Security.Cryptography.Pkcs
    $bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Path).Path)
    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ([BitConverter]::ToUInt32($bytes, $peOffset) -ne 0x00004550) { throw "$Path is not a PE file." }
    $optional = $peOffset + 4 + 20
    $magic = [BitConverter]::ToUInt16($bytes, $optional)
    $directories = switch ($magic) {
        0x10B { $optional + 96 }   # PE32
        0x20B { $optional + 112 }  # PE32+
        default { throw "$Path has an unknown optional header (0x$('{0:X}' -f $magic))." }
    }
    $tableOffset = [BitConverter]::ToInt32($bytes, $directories + 4 * 8)
    $tableSize = [BitConverter]::ToInt32($bytes, $directories + 4 * 8 + 4)
    if ($tableSize -le 8 -or $tableOffset + $tableSize -gt $bytes.Length) { return $null }
    # WIN_CERTIFICATE: dwLength, wRevision, wCertificateType (2 = PKCS #7 SignedData).
    $length = [BitConverter]::ToInt32($bytes, $tableOffset)
    $type = [BitConverter]::ToUInt16($bytes, $tableOffset + 6)
    if ($type -ne 2 -or $length -le 8 -or $length -gt $tableSize) { return $null }
    $cms = [Security.Cryptography.Pkcs.SignedCms]::new()
    $cms.Decode([byte[]] $bytes[($tableOffset + 8)..($tableOffset + $length - 1)])
    foreach ($attribute in $cms.SignerInfos[0].UnsignedAttributes) {
        if ($attribute.Oid.Value -ne $script:Rfc3161CounterSignOid) { continue }
        $token = $null
        $read = 0
        if ([Security.Cryptography.Pkcs.Rfc3161TimestampToken]::TryDecode(
                $attribute.Values[0].RawData, [ref] $token, [ref] $read)) {
            return $token
        }
    }
    return $null
}

function Find-SignTool {
    [CmdletBinding()]
    [OutputType([string])]
    param()
    # Windows SDK layout: <Windows Kits>\10\bin\<version>\x64\signtool.exe; take the newest.
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    Get-ChildItem -Path $kits -Directory -Filter '10.*' -ErrorAction SilentlyContinue |
        Sort-Object { [version] $_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
}

function Assert-PinnedSignature {
    <#
    .SYNOPSIS
        Throws unless the file is validly signed with the pinned certificate and has an
        RFC 3161 timestamp.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)] [string] $Path,
        [Parameter(Mandatory)] [pscustomobject] $Pinned,
        # signtool.exe; when given, `signtool verify /pa /v` must pass as well.
        [string] $SignTool
    )

    $name = Split-Path -Leaf $Path
    if ($SignTool) {
        & $SignTool verify /pa /v $Path
        if ($LASTEXITCODE -ne 0) { throw "signtool verify failed for $name (exit code $LASTEXITCODE)." }
    }
    $sig = Get-AuthenticodeSignature -FilePath $Path
    if ($sig.Status -ne 'Valid') { throw "Signature of $name is not valid: $($sig.Status)." }
    $signer = $sig.SignerCertificate.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256)
    if ($signer -ne $Pinned.Sha256) {
        throw "$name is signed with certificate SHA-256 $signer, expected $($Pinned.Sha256)."
    }
    if (-not $sig.TimeStamperCertificate) { throw "Signature of $name has no timestamp." }
    $token = Get-AuthenticodeTimestamp -Path $Path
    if (-not $token) { throw "Signature of $name has no RFC 3161 timestamp." }
    $tsa = $sig.TimeStamperCertificate
    Write-Output ("{0}: valid, signed by {1}, RFC 3161 timestamp {2:u} from {3}" -f
        $name, $Pinned.Certificate.GetNameInfo('SimpleName', $false),
        $token.TokenInfo.Timestamp.UtcDateTime, $tsa.GetNameInfo('SimpleName', $false))
}
