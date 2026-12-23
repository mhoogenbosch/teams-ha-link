<#
.SYNOPSIS
    Builds the sample files for the updater's verification test (CI only, Windows).

.DESCRIPTION
    From a release build of teams-ha-link.exe this writes, into -OutDir:
      signed.exe          signed with a throwaway test certificate (the "pinned" signer)
      unsigned.exe        the build as it is
      other-signer.exe    signed with a second throwaway certificate
      wrong-arch.exe      PE Machine patched to ARM64 (0xAA64), then signed with the test certificate
      tampered.exe        signed.exe with one byte flipped after signing
      test-signer.sha256  the SHA-256 of the test certificate, lowercase hex
      timestamped         only when the Certum RFC 3161 timestamp server answered

    Both certificates are created for this run and trusted in the machine root store of the
    CI runner (a throwaway VM). Nothing here touches the real signing certificate.
    `cargo test -- --ignored verify_ci_samples` then reads the folder from THL_UPDATE_SAMPLES.

.EXAMPLE
    ./scripts/ci/New-UpdateSamples.ps1 -Exe target/x86_64-pc-windows-msvc/release/teams-ha-link.exe -OutDir $env:RUNNER_TEMP/samples
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $OutDir,
    [string] $TimestampServer = 'http://time.certum.pl'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\codesign\CodeSigning.ps1')

if (-not $env:CI) { throw 'This script trusts new root certificates; it only runs on a CI runner (CI is not set).' }

$null = New-Item -ItemType Directory -Force -Path $OutDir
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path
$tool = Find-SignTool

# Two throwaway code-signing certificates, each trusted as a root (self-signed).
$certs = foreach ($name in 'THL update test signer', 'THL update other signer') {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=$name" `
        -CertStoreLocation Cert:\CurrentUser\My -KeyAlgorithm RSA -KeyLength 3072 `
        -HashAlgorithm SHA256 -NotAfter (Get-Date).AddDays(2)
    $cer = Join-Path $env:RUNNER_TEMP "$($cert.Thumbprint).cer"
    $null = Export-Certificate -Cert $cert -FilePath $cer
    $null = Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\Root
    $cert
}
$signer, $other = $certs

$timestamped = $true
function Invoke-SampleSign {
    [CmdletBinding()]
    param([string] $Path, [System.Security.Cryptography.X509Certificates.X509Certificate2] $Cert)
    $common = @('sign', '/fd', 'SHA256', '/s', 'My', '/sha1', $Cert.Thumbprint)
    if ($script:timestamped) {
        & $tool @common /tr $TimestampServer /td SHA256 $Path | Out-Null
        if ($LASTEXITCODE -eq 0) { return }
        # The timestamp server is outside our control: carry on without it, the test
        # then skips the timestamp checks.
        Write-Warning "Signing with a timestamp failed (exit code $LASTEXITCODE); signing without."
        $script:timestamped = $false
    }
    & $tool @common $Path | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed for $Path (exit code $LASTEXITCODE)." }
}

$unsigned = Join-Path $OutDir 'unsigned.exe'
Copy-Item -LiteralPath $Exe -Destination $unsigned -Force

$signed = Join-Path $OutDir 'signed.exe'
Copy-Item -LiteralPath $Exe -Destination $signed -Force
Invoke-SampleSign -Path $signed -Cert $signer

$otherSigned = Join-Path $OutDir 'other-signer.exe'
Copy-Item -LiteralPath $Exe -Destination $otherSigned -Force
Invoke-SampleSign -Path $otherSigned -Cert $other

# Machine field: e_lfanew at 0x3C points at "PE\0\0", the 2-byte Machine follows it.
$bytes = [IO.File]::ReadAllBytes($Exe)
$pe = [BitConverter]::ToInt32($bytes, 0x3C)
$bytes[$pe + 4] = 0x64
$bytes[$pe + 5] = 0xAA
$wrongArch = Join-Path $OutDir 'wrong-arch.exe'
[IO.File]::WriteAllBytes($wrongArch, $bytes)
if ((Get-PeMachine -Path $wrongArch) -ne 0xAA64) { throw 'Patching the PE Machine field failed.' }
Invoke-SampleSign -Path $wrongArch -Cert $signer

# One byte in the middle of the signed image (inside the hashed code, far from the
# certificate table at the end).
$bytes = [IO.File]::ReadAllBytes($signed)
$bytes[[int]($bytes.Length / 2)] = $bytes[[int]($bytes.Length / 2)] -bxor 0xFF
[IO.File]::WriteAllBytes((Join-Path $OutDir 'tampered.exe'), $bytes)

$pin = $signer.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256).ToLowerInvariant()
[IO.File]::WriteAllText((Join-Path $OutDir 'test-signer.sha256'), "$pin`n")
if ($timestamped) {
    [IO.File]::WriteAllText((Join-Path $OutDir 'timestamped'), "$TimestampServer`n")
}

Write-Output "Samples in ${OutDir}: test signer SHA-256 $pin, timestamped: $timestamped"
Get-ChildItem -LiteralPath $OutDir | Format-Table Name, Length -AutoSize | Out-String | Write-Output
