#Requires -Version 7.0
<#
.SYNOPSIS
    Authenticode-signs files with the committed certificate (its key in SimplySign) and
    checks the result.

.DESCRIPTION
    For each file:
      signtool sign /fd SHA256 /tr <Certum RFC 3161 server> /td SHA256 /sha1 <thumbprint>
    and then Assert-PinnedSignature (Certificate.ps1): `signtool verify /pa /v`, a Valid
    signature, the signer's SHA-256 equal to the committed PEM's, and an RFC 3161 timestamp.

    The thumbprint is derived from the PEM given with -CertificatePath; it is public, not a
    secret. signtool finds the certificate in Cert:\CurrentUser\My, where SimplySign Desktop
    puts it (Connect-SimplySign.ps1).

    Authenticode signs PE files of any architecture, so the x64 signtool also signs the
    ARM64 exe (checked: an x64 machine signed the ARM64 build, machine type 0xAA64).

    Sources: see docs/CODESIGNING.md ("Sources").

.EXAMPLE
    ./Sign-File.ps1 -CertificatePath docs/codesign/certum-2026.pem -Path dist/teams-ha-link-x64.exe, dist/teams-ha-link-arm64.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $CertificatePath,
    [Parameter(Mandatory)] [string[]] $Path,
    # Certum's timestamp server, as given in Certum's signtool manual.
    [string] $TimestampUrl = 'http://time.certum.pl'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Certificate.ps1')

$pinned = Get-PinnedCertificate -Path $CertificatePath
$signtool = Find-SignTool
if (-not $signtool) { throw 'signtool.exe was not found in the Windows SDK.' }
Write-Output "Using $signtool"

foreach ($file in $Path) {
    $full = (Resolve-Path -LiteralPath $file).Path
    $name = Split-Path -Leaf $full

    & $signtool sign /fd SHA256 /tr $TimestampUrl /td SHA256 /sha1 $pinned.Sha1 $full
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed for $name (exit code $LASTEXITCODE)." }

    Assert-PinnedSignature -Path $full -Pinned $pinned -SignTool $signtool
}
