#Requires -Version 7.2
<#
.SYNOPSIS
    Checks that files are signed with the committed certificate. Needs no credentials.

.DESCRIPTION
    For each file (Assert-PinnedSignature in CodeSigning.ps1):
      - `signtool verify /pa /v` passes;
      - Get-AuthenticodeSignature reports Valid;
      - the signer certificate's SHA-256 equals that of the PEM given with -CertificatePath;
      - the signature holds an RFC 3161 timestamp token from Certum;
      - DependentLoadFlags is still 0x800.
    Used by sign-release.ps1 and by the attest-signed workflow; anyone can run it on a
    download.

    -SelfTest checks the checker on a file that is signed already (Git for Windows' git.exe):
    it must pass when pinned to that file's own signer, and fail when pinned to the
    committed certificate.

.EXAMPLE
    ./scripts/codesign/Test-Signature.ps1 -Path .\teams-ha-link-x64.exe
#>
[CmdletBinding(DefaultParameterSetName = 'Check')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Check')] [string[]] $Path,
    [Parameter(Mandatory, ParameterSetName = 'SelfTest')] [switch] $SelfTest,
    [string] $CertificatePath = (Join-Path $PSScriptRoot '..\..\docs\codesign\certum-2026.pem'),
    [string] $SignTool
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'CodeSigning.ps1')

$pinned = Get-PinnedCertificate -Path $CertificatePath
Write-Output "Expected signer: $($pinned.Subject)"
Write-Output "  SHA-256 $($pinned.Sha256)"

if ($SelfTest) {
    $sample = Join-Path $env:ProgramFiles 'Git\cmd\git.exe'
    if (-not (Test-Path $sample)) { throw "Self-test sample $sample not found." }
    $own = (Get-AuthenticodeSignature -FilePath $sample).SignerCertificate
    $ownPin = [pscustomobject]@{
        Sha256 = $own.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256)
    }
    $result = Assert-PinnedSignature -Path $sample -Pinned $ownPin -TimestampAuthority '' -SkipLoadFlags
    Write-Output "Own signer accepted: $($result.Signer), RFC 3161 timestamp $($result.Timestamp.ToString('u'))"
    $failed = $false
    try { $null = Assert-PinnedSignature -Path $sample -Pinned $pinned -SkipLoadFlags } catch { $failed = $true }
    if (-not $failed) { throw 'Self-test: a file signed by someone else passed the check.' }
    Write-Output 'Self-test passed: the own signer is accepted, another certificate is refused.'
    return
}

$tool = Find-SignTool -Preferred $SignTool
foreach ($file in $Path) {
    Assert-PinnedSignature -Path (Resolve-Path -LiteralPath $file).Path -Pinned $pinned -SignTool $tool |
        Format-List | Out-String | Write-Output
}
