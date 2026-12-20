#Requires -Version 7.0
<#
.SYNOPSIS
    Checks that files are validly Authenticode-signed with the committed certificate and carry
    an RFC 3161 timestamp. Needs no secrets.

.DESCRIPTION
    For each file: `signtool verify /pa /v` (when signtool is found), Get-AuthenticodeSignature
    must report Valid, the signer certificate's SHA-256 must equal that of the PEM given with
    -CertificatePath, and the signature must hold an RFC 3161 timestamp token.

    -SelfTest checks the checker itself on a file that is signed already (Git for Windows'
    git.exe on the runner): it must pass when pinned to that file's own signer, and fail when
    pinned to the committed certificate.

.EXAMPLE
    ./Test-Signature.ps1 -CertificatePath docs/codesign/certum-2026.pem -Path dist/teams-ha-link-x64.exe
#>
[CmdletBinding(DefaultParameterSetName = 'Check')]
param(
    [Parameter(Mandatory)] [string] $CertificatePath,
    [Parameter(Mandatory, ParameterSetName = 'Check')] [string[]] $Path,
    [Parameter(Mandatory, ParameterSetName = 'SelfTest')] [switch] $SelfTest
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Certificate.ps1')

$pinned = Get-PinnedCertificate -Path $CertificatePath
Write-Output "Expected signer: $($pinned.Certificate.Subject)"
Write-Output "  SHA-1   $($pinned.Sha1)"
Write-Output "  SHA-256 $($pinned.Sha256)"

if ($SelfTest) {
    $sample = Join-Path $env:ProgramFiles 'Git\cmd\git.exe'
    if (-not (Test-Path $sample)) { throw "Self-test sample $sample not found." }
    $own = (Get-AuthenticodeSignature -FilePath $sample).SignerCertificate
    $ownPin = [pscustomobject]@{
        Certificate = $own
        Sha1        = $own.Thumbprint
        Sha256      = $own.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256)
    }
    Assert-PinnedSignature -Path $sample -Pinned $ownPin
    $failed = $false
    try { Assert-PinnedSignature -Path $sample -Pinned $pinned | Out-Null } catch { $failed = $true }
    if (-not $failed) { throw 'Self-test: a file signed by someone else passed the check.' }
    Write-Output 'Self-test passed: the own signer is accepted, another certificate is refused.'
    return
}

$signtool = Find-SignTool
if (-not $signtool) { throw 'signtool.exe was not found in the Windows SDK.' }
foreach ($file in $Path) {
    Assert-PinnedSignature -Path (Resolve-Path -LiteralPath $file).Path -Pinned $pinned -SignTool $signtool
}
