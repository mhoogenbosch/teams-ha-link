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
      2. Download teams-ha-link-x64.exe and teams-ha-link-arm64.exe into a new work folder.
      3. Before signing, check each: not signed yet, the right PE Machine for its name, and
         its build attestation from release.yml at this tag. Only what CI built gets signed.
      4. Sign each with the certificate in docs/codesign/certum-2026.pem (its thumbprint is
         derived from the PEM) and an RFC 3161 timestamp from Certum.
      5. Verify each: signtool verify /pa, signer SHA-256 equal to the PEM's, an RFC 3161
         timestamp from Certum, DependentLoadFlags still 0x800, the PE Machine.
      6. Write new .sha256 files in the format release.yml uses.
      7. Upload the exes and .sha256 files to the draft (--clobber), download them again and
         compare. Skipped with -DryRun. If this step fails, the signed files stay in the work
         folder; retry with -Resume <work folder> or the printed gh command.
      8. Print a summary with the SHA-256 of the unsigned (attested) and the signed files.

.PARAMETER Tag
    The release tag, for example v0.1.4.

.PARAMETER SignTool
    Path to signtool.exe. Default: the Windows SDK Build Tools NuGet package under
    %USERPROFILE%\Tools\sdk-buildtools; if that does not exist, signtool.exe on PATH, then
    an installed Windows SDK.

.PARAMETER DryRun
    Sign and verify, but do not upload. The signed files stay in the work folder.

.PARAMETER Resume
    A work folder kept by an earlier run (after -DryRun or a failed upload). Verifies the
    signed files there again and uploads them; needs no SimplySign login.

.EXAMPLE
    ./scripts/sign-release.ps1 -Tag v0.1.4 -DryRun
    ./scripts/sign-release.ps1 -Tag v0.1.4
    ./scripts/sign-release.ps1 -Tag v0.1.4 -Resume $env:TEMP\thl-sign-v0.1.4-1a2b3c4d
#>
[CmdletBinding(DefaultParameterSetName = 'Sign')]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$')]
    [string] $Tag,
    [Parameter(ParameterSetName = 'Sign')]
    [string] $SignTool = (Join-Path $env:USERPROFILE 'Tools\sdk-buildtools\x64\signtool.exe'),
    [Parameter(ParameterSetName = 'Sign')]
    [switch] $DryRun,
    [Parameter(Mandatory, ParameterSetName = 'Resume')]
    [string] $Resume
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'codesign\CodeSigning.ps1')

# Fixed on purpose: the script signs and uploads for this repository only, with Certum's
# timestamp server from Certum's signtool manual.
$Repo = 'mhoogenbosch/teams-ha-link'
$TimestampUrl = 'http://time.certum.pl'
$Description = 'Teams HA Link'
$DescriptionUrl = 'https://github.com/mhoogenbosch/teams-ha-link'
$exeNames = 'teams-ha-link-x64.exe', 'teams-ha-link-arm64.exe'
$releaseWorkflow = "$Repo/.github/workflows/release.yml"
$manifestName = 'sign-release.json'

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

function Get-UploadCommand([string[]] $Assets) {
    $quoted = $Assets | ForEach-Object { "`"$_`"" }
    return "gh release upload $Tag $($quoted -join ' ') --clobber -R $Repo"
}

function Send-Signed([string] $Work, [string[]] $Assets) {
    # Upload to the draft and compare what GitHub serves with the local files.
    Assert-Draft   # it may have been published in the meantime
    $null = Invoke-Gh 'Uploading' (@('release', 'upload', $Tag) + $Assets + @('--clobber', '-R', $Repo))
    $check = Join-Path $Work ('uploaded-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Path $check | Out-Null
    foreach ($asset in $Assets) {
        $name = Split-Path -Leaf $asset
        $null = Invoke-Gh "Downloading $name again" @('release', 'download', $Tag, '-R', $Repo, '-p', $name, '-D', $check)
        $local = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash
        $remote = (Get-FileHash -LiteralPath (Join-Path $check $name) -Algorithm SHA256).Hash
        if ($local -ne $remote) { throw "$name on the draft differs from the signed file." }
    }
    Remove-Item -LiteralPath $check -Recurse -Force
}

function Assert-SignedFile([string] $File, [pscustomobject] $Pinned, [string] $Tool) {
    # All checks on a signed exe; also checks that its .sha256 file (if any) matches.
    $result = Assert-PinnedSignature -Path $File -Pinned $Pinned -SignTool $Tool
    $sumFile = "$File.sha256"
    if (Test-Path -LiteralPath $sumFile) {
        $expected = Format-Sha256Line -Hash $result.Sha256 -Name (Split-Path -Leaf $File)
        if ([IO.File]::ReadAllText($sumFile) -cne $expected) { throw "$sumFile does not match the signed file." }
    }
    return $result
}

function Write-Summary([pscustomobject[]] $Rows, [pscustomobject] $Pinned, [bool] $Uploaded, [string] $Work) {
    Write-Output ''
    Write-Output "Signed $Tag with $($Pinned.Publisher) (certificate SHA-256 $($Pinned.Sha256)):"
    $Rows | Format-Table File, Machine, Timestamp, Tsa -AutoSize | Out-String -Width 200 | Write-Output
    Write-Output 'For the release notes or the PR (the build attestation covers the unsigned file):'
    foreach ($row in $Rows) {
        Write-Output "- ``$($row.File)``: unsigned build SHA-256 ``$($row.UnsignedSha256)``, signed SHA-256 ``$($row.Sha256)``"
    }
    Write-Output ''
    if ($Uploaded) {
        Write-Output 'Uploaded to the draft and checked. Next:'
        Write-Output '  1. Log out of SimplySign Desktop.'
        Write-Output "  2. gh workflow run attest-signed.yml -R $Repo -f tag=$Tag"
        Write-Output "  3. ./scripts/check-draft.ps1 -Tag $Tag"
    } else {
        Write-Output "Dry run: nothing uploaded. The signed files are in $Work"
        Write-Output "Upload them later with: ./scripts/sign-release.ps1 -Tag $Tag -Resume `"$Work`""
    }
}

if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw 'The GitHub CLI (gh) is not on PATH.' }
$pinned = Get-PinnedCertificate -Path (Join-Path $PSScriptRoot '..\docs\codesign\certum-2026.pem')

# --- resume: verify the kept signed files and upload them --------------------------------------
if ($PSCmdlet.ParameterSetName -eq 'Resume') {
    $work = (Resolve-Path -LiteralPath $Resume).Path
    $manifest = Get-Content -LiteralPath (Join-Path $work $manifestName) -Raw | ConvertFrom-Json
    if ($manifest.Tag -ne $Tag) { throw "$work holds files signed for $($manifest.Tag), not $Tag." }
    $tool = Find-SignTool -Preferred (Join-Path $env:USERPROFILE 'Tools\sdk-buildtools\x64\signtool.exe')
    $files = $exeNames | ForEach-Object { Join-Path $work $_ }
    $rows = foreach ($file in $files) {
        $result = Assert-SignedFile -File $file -Pinned $pinned -Tool $tool
        $entry = $manifest.Files | Where-Object File -EQ $result.File
        if (-not $entry -or $entry.Sha256 -ne $result.Sha256) { throw "$($result.File) changed since it was signed." }
        $result | Add-Member -NotePropertyName UnsignedSha256 -NotePropertyValue $entry.UnsignedSha256 -PassThru
    }
    $assets = $files + ($files | ForEach-Object { "$_.sha256" })
    try {
        Send-Signed -Work $work -Assets $assets
    } catch {
        Write-Output "Upload failed; the signed files stay in $work. Retry with:"
        Write-Output "  ./scripts/sign-release.ps1 -Tag $Tag -Resume `"$work`""
        Write-Output "  or: $(Get-UploadCommand $assets)"
        throw
    }
    Write-Summary -Rows $rows -Pinned $pinned -Uploaded $true -Work $work
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    return
}

# --- certificate and signtool ------------------------------------------------------------------
if ($pinned.NotAfter -le (Get-Date)) {
    throw "The certificate expired on $($pinned.NotAfter.ToString('yyyy-MM-dd')); renew it first (docs/CODESIGNING.md)."
}
# Only shows that SimplySign Desktop registered the certificate, not that the session is
# still logged in; signtool reports that (see below).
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
Write-Output "Work folder: $work"
$keep = $false
try {
    foreach ($name in $exeNames) {
        $null = Invoke-Gh "Downloading $name" @('release', 'download', $Tag, '-R', $Repo, '-p', $name, '-D', $work)
    }
    $files = $exeNames | ForEach-Object { Join-Path $work $_ }

    # --- only what CI built: not signed, right architecture, attested ----------------------
    $unsigned = @{}
    foreach ($file in $files) {
        $name = Split-Path -Leaf $file
        $status = (Get-AuthenticodeSignature -FilePath $file).Status
        if ($status -ne 'NotSigned') {
            throw "$name in draft $Tag is already signed ($status). Signing it again is not supported; recreate the draft (docs/CODESIGNING.md, 'If something goes wrong')."
        }
        $machine = Get-PeMachine -Path $file
        $expected = Get-ExpectedMachine -Name $name
        if ($machine -ne $expected) { throw ('{0}: PE Machine is 0x{1:X4}, expected 0x{2:X4}.' -f $name, $machine, $expected) }
        $null = Invoke-Gh "Checking the build attestation of $name" @(
            'attestation', 'verify', $file, '-R', $Repo,
            '--signer-workflow', $releaseWorkflow,
            '--source-ref', "refs/tags/$Tag",
            '--deny-self-hosted-runners')
        $unsigned[$name] = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Output "Attested by release.yml at ${Tag}: $name (unsigned SHA-256 $($unsigned[$name]))"
    }

    # --- sign and verify -------------------------------------------------------------------
    $rows = foreach ($file in $files) {
        $name = Split-Path -Leaf $file
        $out = & $tool sign /sha1 $pinned.Sha1 /fd sha256 /tr $TimestampUrl /td sha256 /d $Description /du $DescriptionUrl /v $file 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0) {
            $hint = ''
            # Typical when the SimplySign session ended: no usable certificate or key, or the
            # smart-card service refuses (NTE_*/SCARD_* codes).
            if ($out -match 'No certificates were found|0x8009[0-9A-Fa-f]{4}|0x8010[0-9A-Fa-f]{4}|smart card|keyset') {
                $hint = "`nThis looks like SimplySign Desktop is not connected: log in to SimplySign Desktop first."
            }
            throw "signtool sign failed for $name (exit code $LASTEXITCODE).$hint`nsigntool output:`n$out"
        }
        Write-Verbose $out
        $result = Assert-PinnedSignature -Path $file -Pinned $pinned -SignTool $tool
        $null = Write-Sha256File -Path $file
        $result | Add-Member -NotePropertyName UnsignedSha256 -NotePropertyValue $unsigned[$name] -PassThru
    }
    # Lets -Resume check that the kept files are the ones signed here, for this tag.
    @{ Tag = $Tag; Files = @($rows | Select-Object File, UnsignedSha256, Sha256) } |
        ConvertTo-Json -Depth 4 |
        Set-Content -LiteralPath (Join-Path $work $manifestName) -Encoding utf8NoBOM

    # --- upload ----------------------------------------------------------------------------
    $assets = $files + ($files | ForEach-Object { "$_.sha256" })
    if ($DryRun) {
        $keep = $true
        Write-Summary -Rows $rows -Pinned $pinned -Uploaded $false -Work $work
    } else {
        try {
            Send-Signed -Work $work -Assets $assets
        } catch {
            $keep = $true
            Write-Output "Upload failed; the signed files stay in $work. Retry with:"
            Write-Output "  ./scripts/sign-release.ps1 -Tag $Tag -Resume `"$work`""
            Write-Output "  or: $(Get-UploadCommand $assets)"
            throw
        }
        Write-Summary -Rows $rows -Pinned $pinned -Uploaded $true -Work $work
    }
} finally {
    if (-not $keep) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}
