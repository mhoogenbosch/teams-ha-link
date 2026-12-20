#Requires -Version 7.2
<#
.SYNOPSIS
    Shared helpers for signing and checking the release exes. Dot-source this file.

.DESCRIPTION
    The committed certificate (docs/codesign/certum-2026.pem) is the one source of truth: the
    thumbprint signtool uses and the SHA-256 every signed exe must carry are derived from it,
    never typed in a second place. The certificate and its fingerprints are public.

    Functions:
      Get-PinnedCertificate      Load the PEM; return the certificate, publisher, SHA-1, SHA-256.
      Get-PeMachine              Read the PE Machine field (0x8664 x64, 0xAA64 ARM64).
      Get-ExpectedMachine        The Machine a release asset must have, from its file name.
      Get-DependentLoadFlag     Read DependentLoadFlags from a PE file's load configuration.
      Get-AuthenticodeTimestamp  Read the RFC 3161 timestamp token from a signed PE file.
      Find-SignTool              signtool.exe: the given path, else PATH, else the Windows SDK.
      Format-Sha256Line          One line of a .sha256 file, exactly as release.yml writes it.
      Write-Sha256File           Write <file>.sha256 next to a file.
      Assert-PinnedSignature     Fail unless a file is signed with the pinned certificate,
                                 with an RFC 3161 timestamp from Certum, and still has
                                 DependentLoadFlags 0x800.

    The pure functions (no Windows API) work on any OS, so scripts/codesign/SelfTest.ps1
    runs them in CI on Linux too.
#>

Set-StrictMode -Version Latest

# Code Signing extended key usage.
$script:CodeSigningEku = '1.3.6.1.5.5.7.3.3'
# szOID_RFC3161_counterSign: the unsigned attribute that holds an RFC 3161 timestamp token in
# an Authenticode signature (signtool /tr). The older Authenticode timestamp (/t) is a PKCS #9
# countersignature instead and does not count.
$script:Rfc3161CounterSignOid = '1.3.6.1.4.1.311.3.3.1'
# LOAD_LIBRARY_SEARCH_SYSTEM32, set by /DEPENDENTLOADFLAG:0x800 in .cargo/config.toml.
$script:ExpectedDependentLoadFlags = 0x800
# IMAGE_FILE_MACHINE_* of each release asset.
$script:AssetMachines = @{
    'teams-ha-link-x64.exe'   = 0x8664   # AMD64
    'teams-ha-link-arm64.exe' = 0xAA64   # ARM64
}

function Get-PinnedCertificate {
    <#
    .SYNOPSIS
        Loads exactly one public code-signing certificate from a PEM file.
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
        Subject     = $cert.Subject
        Publisher   = $cert.GetNameInfo([Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
        Sha1        = $cert.Thumbprint.ToUpperInvariant()
        Sha256      = $cert.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256).ToUpperInvariant()
        NotAfter    = $cert.NotAfter
    }
}

function Get-PeLayout {
    # Header positions of a PE image: optional-header magic, data directories, sections.
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)] [byte[]] $Bytes)

    if ($Bytes.Length -lt 0x40 -or $Bytes[0] -ne 0x4D -or $Bytes[1] -ne 0x5A) { throw 'Not a PE file (no MZ header).' }
    $pe = [BitConverter]::ToInt32($Bytes, 0x3C)
    if ($pe -lt 0 -or $pe + 24 -gt $Bytes.Length -or [BitConverter]::ToUInt32($Bytes, $pe) -ne 0x00004550) {
        throw 'Not a PE file (no PE signature).'
    }
    $machine = [BitConverter]::ToUInt16($Bytes, $pe + 4)
    $sectionCount = [BitConverter]::ToUInt16($Bytes, $pe + 6)
    $optionalSize = [BitConverter]::ToUInt16($Bytes, $pe + 20)
    $optional = $pe + 24
    $magic = [BitConverter]::ToUInt16($Bytes, $optional)
    $directories = switch ($magic) {
        0x10B { $optional + 96 }   # PE32
        0x20B { $optional + 112 }  # PE32+
        default { throw ('Unknown optional header magic 0x{0:X}.' -f $magic) }
    }
    $sections = for ($i = 0; $i -lt $sectionCount; $i++) {
        $s = $optional + $optionalSize + 40 * $i
        [pscustomobject]@{
            VirtualSize      = [BitConverter]::ToUInt32($Bytes, $s + 8)
            VirtualAddress   = [BitConverter]::ToUInt32($Bytes, $s + 12)
            SizeOfRawData    = [BitConverter]::ToUInt32($Bytes, $s + 16)
            PointerToRawData = [BitConverter]::ToUInt32($Bytes, $s + 20)
        }
    }
    [pscustomobject]@{ Machine = $machine; Magic = $magic; Directories = $directories; Sections = @($sections) }
}

function Get-PeDirectory {
    # Data directory $Index: its address (an RVA, or a file offset for the certificate table)
    # and size.
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([byte[]] $Bytes, [pscustomobject] $Layout, [int] $Index)

    $at = $Layout.Directories + 8 * $Index
    [pscustomobject]@{
        Address = [BitConverter]::ToUInt32($Bytes, $at)
        Size    = [BitConverter]::ToUInt32($Bytes, $at + 4)
    }
}

function Get-PeMachine {
    <#
    .SYNOPSIS
        Returns the Machine field of a PE file's COFF header.
    #>
    [CmdletBinding()]
    [OutputType([int])]
    param(
        [Parameter(Mandatory, ParameterSetName = 'Path')] [string] $Path,
        [Parameter(Mandatory, ParameterSetName = 'Bytes')] [byte[]] $Bytes
    )

    if ($PSCmdlet.ParameterSetName -eq 'Path') {
        $Bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Path).Path)
    }
    return [int] (Get-PeLayout -Bytes $Bytes).Machine
}

function Get-ExpectedMachine {
    <#
    .SYNOPSIS
        The Machine value a release asset must have (by file name), or $null for another name.
    #>
    [CmdletBinding()]
    [OutputType([int])]
    param([Parameter(Mandatory)] [string] $Name)

    $key = $script:AssetMachines.Keys | Where-Object { $_ -eq $Name } | Select-Object -First 1
    if ($key) { return $script:AssetMachines[$key] }
    return $null
}

function Get-DependentLoadFlag {
    <#
    .SYNOPSIS
        Returns DependentLoadFlags from the load configuration of a PE file (0 when absent).
    #>
    [CmdletBinding()]
    [OutputType([int])]
    param(
        [Parameter(Mandatory, ParameterSetName = 'Path')] [string] $Path,
        [Parameter(Mandatory, ParameterSetName = 'Bytes')] [byte[]] $Bytes
    )

    if ($PSCmdlet.ParameterSetName -eq 'Path') {
        $Bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Path).Path)
    }
    $layout = Get-PeLayout -Bytes $Bytes
    $dir = Get-PeDirectory $Bytes $layout 10   # IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG
    if ($dir.Address -eq 0) { return 0 }
    $section = $layout.Sections | Where-Object {
        $dir.Address -ge $_.VirtualAddress -and
        $dir.Address -lt $_.VirtualAddress + [Math]::Max($_.VirtualSize, $_.SizeOfRawData)
    } | Select-Object -First 1
    if (-not $section) { throw 'The load configuration lies outside every section.' }
    $offset = [long] $section.PointerToRawData + $dir.Address - $section.VirtualAddress
    # IMAGE_LOAD_CONFIG_DIRECTORY: DependentLoadFlags (WORD) follows CSDVersion, at 0x36 in
    # the 32-bit and at 0x4E in the 64-bit layout. A smaller structure predates the field.
    $field = if ($layout.Magic -eq 0x20B) { 0x4E } else { 0x36 }
    if ($offset + 4 -gt $Bytes.Length) { throw 'The load configuration lies outside the file.' }
    $size = [BitConverter]::ToUInt32($Bytes, $offset)
    if ($size -lt $field + 2) { return 0 }
    if ($offset + $field + 2 -gt $Bytes.Length) { throw 'The load configuration lies outside the file.' }
    return [int] [BitConverter]::ToUInt16($Bytes, $offset + $field)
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
    $dir = Get-PeDirectory $bytes (Get-PeLayout -Bytes $bytes) 4   # IMAGE_DIRECTORY_ENTRY_SECURITY
    $tableOffset = [long] $dir.Address
    $tableSize = [long] $dir.Size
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
    <#
    .SYNOPSIS
        Returns signtool.exe: the preferred path if it exists, else the first on PATH, else
        the newest x64 signtool of an installed Windows SDK. Throws when there is none.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([string] $Preferred)

    if ($Preferred -and (Test-Path -LiteralPath $Preferred -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $Preferred).Path
    }
    $onPath = Get-Command signtool.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($onPath) { return $onPath.Source }
    # Windows SDK layout: <Windows Kits>\10\bin\<version>\x64\signtool.exe.
    $kits = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin'
    $sdk = Get-ChildItem -Path $kits -Directory -Filter '10.*' -ErrorAction SilentlyContinue |
        Sort-Object { [version] $_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
    if ($sdk) { return $sdk }
    throw "signtool.exe was not found (not at '$Preferred', not on PATH, not in the Windows SDK)."
}

function Format-Sha256Line {
    <#
    .SYNOPSIS
        One line of a .sha256 file as `sha256sum` writes it in release.yml: the lowercase
        hash, two spaces, the file name, a line feed.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)] [ValidatePattern('^[0-9A-Fa-f]{64}$')] [string] $Hash,
        [Parameter(Mandatory)] [ValidatePattern('^[^\\/\r\n]+$')] [string] $Name
    )
    return "$($Hash.ToLowerInvariant())  $Name`n"
}

function Write-Sha256File {
    <#
    .SYNOPSIS
        Writes <file>.sha256 (ASCII, no BOM, LF) next to the file and returns its path.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param([Parameter(Mandatory)] [string] $Path)

    $full = (Resolve-Path -LiteralPath $Path).Path
    $hash = (Get-FileHash -LiteralPath $full -Algorithm SHA256).Hash
    $line = Format-Sha256Line -Hash $hash -Name (Split-Path -Leaf $full)
    $target = "$full.sha256"
    if ($PSCmdlet.ShouldProcess($target, 'Write')) {
        [IO.File]::WriteAllText($target, $line, [Text.Encoding]::ASCII)
    }
    return $target
}

function Assert-PinnedSignature {
    <#
    .SYNOPSIS
        Throws unless the file is validly signed with the pinned certificate, carries an
        RFC 3161 timestamp from Certum, still has DependentLoadFlags 0x800 and, for a release
        asset name, the right PE Machine. Returns a summary object.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)] [string] $Path,
        [Parameter(Mandatory)] [pscustomobject] $Pinned,
        # signtool.exe; when given, `signtool verify /pa /v` must pass as well.
        [string] $SignTool,
        # The timestamp authority's certificate (subject or issuer) must contain this.
        [string] $TimestampAuthority = 'Certum',
        [switch] $SkipLoadFlags,
        # IMAGE_FILE_MACHINE_* the file must have. Default: from the release asset name; no
        # check for another name.
        [Nullable[int]] $ExpectedMachine
    )

    $name = Split-Path -Leaf $Path
    if ($SignTool) {
        & $SignTool verify /pa /v $Path | Write-Verbose
        if ($LASTEXITCODE -ne 0) { throw "signtool verify /pa failed for $name (exit code $LASTEXITCODE)." }
    }
    $sig = Get-AuthenticodeSignature -FilePath $Path
    if ($sig.Status -ne 'Valid') { throw "Signature of $name is not valid: $($sig.Status)." }
    $signer = $sig.SignerCertificate.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256)
    if ($signer -ne $Pinned.Sha256) {
        throw "$name is signed with certificate SHA-256 $signer, expected $($Pinned.Sha256)."
    }
    $token = Get-AuthenticodeTimestamp -Path $Path
    if (-not $token) { throw "Signature of $name has no RFC 3161 timestamp." }
    $tsa = $sig.TimeStamperCertificate
    if (-not $tsa) { throw "Signature of $name has no timestamp certificate." }
    if ($TimestampAuthority -and "$($tsa.Subject) | $($tsa.Issuer)" -notmatch [regex]::Escape($TimestampAuthority)) {
        throw "The timestamp of $name is not from $TimestampAuthority ($($tsa.Subject))."
    }
    if ($null -eq $ExpectedMachine) { $ExpectedMachine = Get-ExpectedMachine -Name $name }
    if ($null -ne $ExpectedMachine) {
        $machine = Get-PeMachine -Path $Path
        if ($machine -ne $ExpectedMachine) {
            throw ('{0}: PE Machine is 0x{1:X4}, expected 0x{2:X4}.' -f $name, $machine, [int] $ExpectedMachine)
        }
    } else {
        Write-Warning "$name is not a release asset name; its PE Machine was not checked."
    }
    if (-not $SkipLoadFlags) {
        $flags = Get-DependentLoadFlag -Path $Path
        if ($flags -ne $script:ExpectedDependentLoadFlags) {
            throw ('{0}: DependentLoadFlags is 0x{1:X}, expected 0x{2:X}.' -f $name, $flags, $script:ExpectedDependentLoadFlags)
        }
    }
    [pscustomobject]@{
        File      = $name
        Machine   = if ($null -ne $ExpectedMachine) { '0x{0:X4}' -f [int] $ExpectedMachine } else { '' }
        Signer    = $sig.SignerCertificate.GetNameInfo([Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
        Timestamp = $token.TokenInfo.Timestamp.UtcDateTime
        Tsa       = $tsa.GetNameInfo([Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
        Sha256    = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    }
}
