#Requires -Version 7.2
<#
.SYNOPSIS
    Signs the exes of a DRAFT GitHub release with the Certum certificate and uploads them
    back to the draft, with new .sha256 files.

.DESCRIPTION
    Runs on the maintainer's Windows machine, where SimplySign Desktop provides the
    certificate's key (it never leaves Certum's cloud HSM). The script never asks for or
    touches SimplySign credentials: log in to SimplySign Desktop yourself first.

    Steps (docs/CODESIGNING.md has the whole release procedure):
      1. Refuse unless the release is a draft (published releases are immutable).
      2. Download teams-ha-link-x64.exe and teams-ha-link-arm64.exe into a new temp folder.
      3. Before signing, check each against its build attestation from release.yml at this
         tag, and that it is not signed yet: only what CI built gets signed.
      4. Sign each with the certificate in docs/codesign/certum-2026.pem (its thumbprint is
         derived from the PEM) and an RFC 3161 timestamp from Certum.
      5. Verify each: signtool verify /pa, signer SHA-256 equal to the PEM's, an RFC 3161
         timestamp from Certum, DependentLoadFlags still 0x800.
      6. Write new .sha256 files in the format release.yml uses.
      7. Upload the exes and .sha256 files to the draft (--clobber), download them again and
         compare. Skipped with -DryRun or -WhatIf; the signed files then stay in the temp
         folder for inspection.
      8. Print a summary and the next step (the attest-signed workflow).

.PARAMETER Tag
    The release tag, for example v0.1.4.

.PARAMETER SignTool
    Path to signtool.exe. Default: the Windows SDK Build Tools NuGet package under
    %USERPROFILE%\Tools\sdk-buildtools; if that does not exist, signtool.exe on PATH, then
    an installed Windows SDK.

.PARAMETER DryRun
    Sign and verify, but do not upload. Same as -WhatIf.

.EXAMPLE
    ./scripts/sign-release.ps1 -Tag v0.1.4 -DryRun
    ./scripts/sign-release.ps1 -Tag v0.1.4
#>
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$')]
    [string] $Tag,
    [string] $SignTool = (Join-Path $env:USERPROFILE 'Tools\sdk-buildtools\x64\signtool.exe'),
    [string] $Repo = 'mhoogenbosch/teams-ha-link',
    [switch] $DryRun,
    [string] $TimestampUrl = 'http://time.certum.pl'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'codesign\CodeSigning.ps1')

$exeNames = 'teams-ha-link-x64.exe', 'teams-ha-link-arm64.exe'
$releaseWorkflow = "$Repo/.github/workflows/release.yml"

function Invoke-Gh {
    # Runs gh; throws with $What when it fails. Returns its output.
    param([Parameter(Mandatory)] [string] $What, [Parameter(Mandatory)] [string[]] $Arguments)
    $out = & gh @Arguments 2>&1
    if ($LASTEXITCODE -ne 0) { throw "$What failed (gh exit code $LASTEXITCODE):`n$($out | Out-String)" }
    return $out
}

function Assert-Draft {
    $release = Invoke-Gh 'Reading the release' @('release', 'view', $Tag, '-R', $Repo, '--json', 'isDraft,tagName,assets') |
        Out-String | ConvertFrom-Json
    if ($release.tagName -ne $Tag) { throw "Release $Tag not found in $Repo." }
    if (-not $release.isDraft) {
        throw "Release $Tag is published, not a draft. Published releases are immutable; sign only drafts."
    }
    $names = @($release.assets | ForEach-Object name)
    foreach ($name in $exeNames) {
        if ($name -notin $names) { throw "Draft $Tag has no asset $name." }
    }
}

if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw 'The GitHub CLI (gh) is not on PATH.' }

# --- certificate and signtool ------------------------------------------------------------------
$pinned = Get-PinnedCertificate -Path (Join-Path $PSScriptRoot '..\docs\codesign\certum-2026.pem')
if ($pinned.NotAfter -le (Get-Date)) {
    throw "The certificate expired on $($pinned.NotAfter.ToString('yyyy-MM-dd')); renew it first (docs/CODESIGNING.md)."
}
$stored = Get-ChildItem -Path Cert:\CurrentUser\My |
    Where-Object { $_.Thumbprint -eq $pinned.Sha1 } |
    Select-Object -First 1
if (-not $stored -or -not $stored.HasPrivateKey) {
    throw "The signing certificate ($($pinned.Publisher), SHA-1 $($pinned.Sha1)) is not available with its private key: log in to SimplySign Desktop first."
}
$tool = Find-SignTool -Preferred $SignTool
Write-Output "Certificate: $($pinned.Subject)"
Write-Output "  SHA-256 $($pinned.Sha256), valid until $($pinned.NotAfter.ToString('yyyy-MM-dd'))"
Write-Output "signtool:    $tool"

# --- draft and download ------------------------------------------------------------------------
Assert-Draft
$work = Join-Path ([IO.Path]::GetTempPath()) ("thl-sign-$Tag-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $work | Out-Null
Write-Output "Working folder: $work"
$keep = $false
try {
    foreach ($name in $exeNames) {
        $null = Invoke-Gh "Downloading $name" @('release', 'download', $Tag, '-R', $Repo, '-p', $name, '-D', $work)
    }
    $files = $exeNames | ForEach-Object { Join-Path $work $_ }

    # --- only what CI built: attestation, not signed yet -----------------------------------
    foreach ($file in $files) {
        $name = Split-Path -Leaf $file
        $status = (Get-AuthenticodeSignature -FilePath $file).Status
        if ($status -ne 'NotSigned') {
            throw "$name in draft $Tag is already signed ($status). Signing it again is not supported; rebuild the draft from the tag."
        }
        $null = Invoke-Gh "Checking the build attestation of $name" @(
            'attestation', 'verify', $file, '-R', $Repo,
            '--signer-workflow', $releaseWorkflow,
            '--source-ref', "refs/tags/$Tag",
            '--deny-self-hosted-runners')
        Write-Output "Attested by release.yml at $Tag (unsigned): $name"
    }

    # --- sign and verify -------------------------------------------------------------------
    $results = foreach ($file in $files) {
        $name = Split-Path -Leaf $file
        $out = & $tool sign /sha1 $pinned.Sha1 /fd sha256 /tr $TimestampUrl /td sha256 /v $file 2>&1
        if ($LASTEXITCODE -ne 0) {
            Write-Output ($out | Out-String)
            throw "signtool sign failed for $name (exit code $LASTEXITCODE). If SimplySign Desktop is not connected: log in to SimplySign Desktop first."
        }
        Write-Verbose ($out | Out-String)
        $result = Assert-PinnedSignature -Path $file -Pinned $pinned -SignTool $tool
        $null = Write-Sha256File -Path $file
        $result
    }

    # --- upload ----------------------------------------------------------------------------
    $assets = $files + ($files | ForEach-Object { "$_.sha256" })
    $uploaded = $false
    if (-not $DryRun -and $PSCmdlet.ShouldProcess("draft release $Tag in $Repo", 'Upload the signed exes and .sha256 files (--clobber)')) {
        Assert-Draft   # it may have been published in the meantime
        $null = Invoke-Gh 'Uploading' (@('release', 'upload', $Tag) + $assets + @('--clobber', '-R', $Repo))
        $check = Join-Path $work 'uploaded'
        New-Item -ItemType Directory -Path $check | Out-Null
        foreach ($asset in $assets) {
            $name = Split-Path -Leaf $asset
            $null = Invoke-Gh "Downloading $name again" @('release', 'download', $Tag, '-R', $Repo, '-p', $name, '-D', $check)
            $local = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash
            $remote = (Get-FileHash -LiteralPath (Join-Path $check $name) -Algorithm SHA256).Hash
            if ($local -ne $remote) { throw "$name on the draft differs from the signed file." }
        }
        $uploaded = $true
    } else {
        $keep = $true
    }

    # --- summary ---------------------------------------------------------------------------
    Write-Output ''
    Write-Output "Signed $Tag with $($pinned.Publisher) (certificate SHA-256 $($pinned.Sha256)):"
    $results | Format-Table File, Sha256, Timestamp, Tsa -AutoSize | Out-String -Width 200 | Write-Output
    if ($uploaded) {
        Write-Output "Uploaded to the draft and checked. Next: attest the signed files:"
        Write-Output "  gh workflow run attest-signed.yml -R $Repo -f tag=$Tag"
    } else {
        Write-Output "Dry run: nothing uploaded. The signed files are in $work"
    }
} catch {
    $keep = $true
    throw
} finally {
    if (-not $keep) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}
