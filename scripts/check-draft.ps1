#Requires -Version 7.2
<#
.SYNOPSIS
    The last check before publishing a draft release: are the files on the draft signed,
    hashed and attested as they should be? Exits non-zero otherwise.

.DESCRIPTION
    Downloads teams-ha-link-x64.exe and teams-ha-link-arm64.exe and their .sha256 files from
    the draft into a new temp folder, then checks:
      - each .sha256 file matches its exe;
      - each exe passes the same checks as scripts/sign-release.ps1 (Test-Signature.ps1):
        signature, certificate, RFC 3161 timestamp from Certum, DependentLoadFlags, PE Machine;
      - each exe has an attestation from attest-signed.yml on main
        (gh attestation verify --signer-workflow .../attest-signed.yml --source-ref refs/heads/main);
      - the latest attest-signed run for this tag succeeded.
    Needs no SimplySign login.

.EXAMPLE
    ./scripts/check-draft.ps1 -Tag v0.1.4
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$')]
    [string] $Tag,
    [string] $SignTool = (Join-Path $env:USERPROFILE 'Tools\sdk-buildtools\x64\signtool.exe')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'codesign\CodeSigning.ps1')

$Repo = 'mhoogenbosch/teams-ha-link'
$exeNames = 'teams-ha-link-x64.exe', 'teams-ha-link-arm64.exe'

function Invoke-Gh {
    # Runs gh; throws with $What when it fails. Returns its output.
    param([Parameter(Mandatory)] [string] $What, [Parameter(Mandatory)] [string[]] $Arguments)
    $out = & gh @Arguments 2>&1
    if ($LASTEXITCODE -ne 0) { throw "$What failed (gh exit code $LASTEXITCODE):`n$($out | Out-String)" }
    return $out
}

$release = Invoke-Gh 'Reading the release' @('release', 'view', $Tag, '-R', $Repo, '--json', 'isDraft,tagName') |
    Out-String | ConvertFrom-Json
if ($release.tagName -ne $Tag) { throw "Release $Tag not found in $Repo." }
if (-not $release.isDraft) { throw "Release $Tag is already published; this check is for drafts." }

$pinned = Get-PinnedCertificate -Path (Join-Path $PSScriptRoot '..\docs\codesign\certum-2026.pem')
$tool = Find-SignTool -Preferred $SignTool
$work = Join-Path ([IO.Path]::GetTempPath()) ("thl-check-$Tag-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    $rows = foreach ($name in $exeNames) {
        $null = Invoke-Gh "Downloading $name" @('release', 'download', $Tag, '-R', $Repo, '-p', $name, '-p', "$name.sha256", '-D', $work)
        $file = Join-Path $work $name
        $result = Assert-PinnedSignature -Path $file -Pinned $pinned -SignTool $tool
        $expected = Format-Sha256Line -Hash $result.Sha256 -Name $name
        if ([IO.File]::ReadAllText("$file.sha256") -cne $expected) { throw "$name.sha256 on the draft does not match $name." }
        $null = Invoke-Gh "Checking the attestation of the signed $name" @(
            'attestation', 'verify', $file, '-R', $Repo,
            '--signer-workflow', "$Repo/.github/workflows/attest-signed.yml",
            '--source-ref', 'refs/heads/main',
            '--deny-self-hosted-runners')
        $result
    }

    $runs = Invoke-Gh 'Listing attest-signed runs' @(
        'run', 'list', '-R', $Repo, '--workflow', 'attest-signed.yml', '-L', '50',
        '--json', 'displayTitle,status,conclusion,url') | Out-String | ConvertFrom-Json
    $run = @($runs | Where-Object displayTitle -EQ "Attest signed release $Tag") | Select-Object -First 1
    if (-not $run) { throw "No attest-signed run for $Tag. Run: gh workflow run attest-signed.yml -R $Repo -f tag=$Tag" }
    if ($run.status -ne 'completed' -or $run.conclusion -ne 'success') {
        throw "The latest attest-signed run for $Tag is $($run.status)/$($run.conclusion): $($run.url)"
    }

    Write-Output "Draft $Tag is ready to publish:"
    $rows | Format-Table File, Machine, Sha256, Timestamp -AutoSize | Out-String -Width 200 | Write-Output
    Write-Output "attest-signed run: $($run.url)"
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
