#Requires -Version 7.0
<#
.SYNOPSIS
    Authenticode-signs files with the certificate from Cert:\CurrentUser\My and checks the
    result.

.DESCRIPTION
    For each file:
      signtool sign /fd SHA256 /tr <Certum RFC 3161 server> /td SHA256 /sha1 <thumbprint>
      signtool verify /pa /v
    and then Get-AuthenticodeSignature must report Valid, the signer thumbprint must be the
    pinned one, and the signature must carry a timestamp.

    Authenticode signs PE files of any architecture, so the x64 signtool also signs the
    ARM64 exe (checked: an x64 machine signed the ARM64 build, machine type 0xAA64).

    The thumbprint comes from the CERTUM_THUMBPRINT environment variable.
    Sources: see docs/CODESIGNING.md ("Sources").

.EXAMPLE
    ./Sign-File.ps1 -Path dist/teams-ha-link-x64.exe, dist/teams-ha-link-arm64.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string[]] $Path,
    # Certum's timestamp server, as given in Certum's signtool manual.
    [string] $TimestampUrl = 'http://time.certum.pl'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$thumbprint = ([Environment]::GetEnvironmentVariable('CERTUM_THUMBPRINT') ?? '').Replace(' ', '').ToUpperInvariant()
if ($thumbprint -notmatch '^[0-9A-F]{40}$') { throw 'CERTUM_THUMBPRINT must be 40 hexadecimal characters.' }
Write-Output "::add-mask::$thumbprint"

function Find-SignTool {
    # Windows SDK layout: <Windows Kits>\10\bin\<version>\x64\signtool.exe; take the newest.
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $tool = Get-ChildItem -Path $kits -Directory -Filter '10.*' -ErrorAction SilentlyContinue |
        Sort-Object { [version] $_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
    if (-not $tool) { throw "signtool.exe was not found under $kits." }
    return $tool
}

$signtool = Find-SignTool
Write-Output "Using $signtool"

foreach ($file in $Path) {
    $full = (Resolve-Path -LiteralPath $file).Path
    $name = Split-Path -Leaf $full

    & $signtool sign /fd SHA256 /tr $TimestampUrl /td SHA256 /sha1 $thumbprint $full
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed for $name (exit code $LASTEXITCODE)." }

    & $signtool verify /pa /v $full
    if ($LASTEXITCODE -ne 0) { throw "signtool verify failed for $name (exit code $LASTEXITCODE)." }

    $sig = Get-AuthenticodeSignature -FilePath $full
    if ($sig.Status -ne 'Valid') { throw "Signature of $name is not valid: $($sig.Status)." }
    if ($sig.SignerCertificate.Thumbprint -ne $thumbprint) {
        throw "Signature of $name was made with a different certificate."
    }
    if (-not $sig.TimeStamperCertificate) { throw "Signature of $name has no timestamp." }
    Write-Output "Signed and verified: $name"
}
