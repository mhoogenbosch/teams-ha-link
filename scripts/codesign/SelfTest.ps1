#Requires -Version 7.2
<#
.SYNOPSIS
    Self-test of the pure parts of the signing scripts. Runs on Linux and Windows (CI).

.DESCRIPTION
    Checks, without signtool, credentials or the network:
      - the committed PEM: one public code-signing certificate, SHA-1 and SHA-256 in the
        expected format; a PEM with a private key or two certificates is refused;
      - the .sha256 format: identical to `sha256sum` (on Linux) and to a known vector;
      - the DependentLoadFlags reader on synthetic PE32 and PE32+ images;
      - README.md, SECURITY.md and docs/CODESIGNING.md publish the certificate's subject and
        SHA-256 exactly as derived from the PEM.

.EXAMPLE
    pwsh scripts/codesign/SelfTest.ps1
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'CodeSigning.ps1')

$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$script:failures = [Collections.Generic.List[string]]::new()
$script:passed = 0

function Test-That([string] $Name, [scriptblock] $Check) {
    try {
        $ok = & $Check
        if ($ok -eq $true) { $script:passed++ } else { $script:failures.Add("$Name (got: $ok)") }
    } catch {
        $script:failures.Add("$Name (threw: $($_.Exception.Message))")
    }
}

function Test-Throw([string] $Name, [scriptblock] $Action) {
    try { & $Action | Out-Null; $script:failures.Add("$Name (did not throw)") } catch { $script:passed++ }
}

# A minimal PE image with one section that holds a load configuration directory.
function Get-TestPe([bool] $Pe64, [int] $Flags, [int] $LoadConfigSize = 0x140, [bool] $NoLoadConfig = $false, [int] $Machine = 0x8664) {
    $b = [byte[]]::new(0x400)
    $b[0] = 0x4D; $b[1] = 0x5A
    [BitConverter]::GetBytes([int] 0x80).CopyTo($b, 0x3C)
    [BitConverter]::GetBytes([uint32] 0x00004550).CopyTo($b, 0x80)
    $optionalSize = if ($Pe64) { 240 } else { 224 }
    [BitConverter]::GetBytes([uint16] $Machine).CopyTo($b, 0x84)          # Machine
    [BitConverter]::GetBytes([uint16] 1).CopyTo($b, 0x86)                 # NumberOfSections
    [BitConverter]::GetBytes([uint16] $optionalSize).CopyTo($b, 0x94)     # SizeOfOptionalHeader
    $optional = 0x98
    [BitConverter]::GetBytes([uint16] $(if ($Pe64) { 0x20B } else { 0x10B })).CopyTo($b, $optional)
    $dirs = $optional + $(if ($Pe64) { 112 } else { 96 })
    if (-not $NoLoadConfig) {
        [BitConverter]::GetBytes([uint32] 0x1010).CopyTo($b, $dirs + 80)  # RVA of directory 10
        [BitConverter]::GetBytes([uint32] $LoadConfigSize).CopyTo($b, $dirs + 84)
    }
    $section = $optional + $optionalSize
    [BitConverter]::GetBytes([uint32] 0x200).CopyTo($b, $section + 8)     # VirtualSize
    [BitConverter]::GetBytes([uint32] 0x1000).CopyTo($b, $section + 12)   # VirtualAddress
    [BitConverter]::GetBytes([uint32] 0x200).CopyTo($b, $section + 16)    # SizeOfRawData
    [BitConverter]::GetBytes([uint32] 0x200).CopyTo($b, $section + 20)    # PointerToRawData
    $loadConfig = 0x210
    [BitConverter]::GetBytes([uint32] $LoadConfigSize).CopyTo($b, $loadConfig)
    $field = if ($Pe64) { 0x4E } else { 0x36 }
    [BitConverter]::GetBytes([uint16] $Flags).CopyTo($b, $loadConfig + $field)
    return , $b
}

# --- certificate -------------------------------------------------------------------------
$pemPath = Join-Path $root 'docs/codesign/certum-2026.pem'
$pinned = Get-PinnedCertificate -Path $pemPath
Test-That 'SHA-1 is 40 uppercase hex digits' { $pinned.Sha1 -cmatch '^[0-9A-F]{40}$' }
Test-That 'SHA-256 is 64 uppercase hex digits' { $pinned.Sha256 -cmatch '^[0-9A-F]{64}$' }
Test-That 'the publisher name is the CN' { $pinned.Subject -like "CN=$($pinned.Publisher),*" }
$pem = Get-Content -LiteralPath $pemPath -Raw
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("thl-selftest-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $two = Join-Path $tmp 'two.pem'
    Set-Content -LiteralPath $two -Value ($pem + $pem) -NoNewline
    Test-Throw 'a PEM with two certificates is refused' { Get-PinnedCertificate -Path $two }
    $key = Join-Path $tmp 'key.pem'
    Set-Content -LiteralPath $key -Value ($pem + "-----BEGIN PRIVATE KEY-----`nAAAA`n-----END PRIVATE KEY-----`n") -NoNewline
    Test-Throw 'a PEM with a private key is refused' { Get-PinnedCertificate -Path $key }

    # --- .sha256 format ------------------------------------------------------------------
    Test-That 'known vector' {
        (Format-Sha256Line -Hash 'BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD' -Name 'teams-ha-link-x64.exe') -ceq
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  teams-ha-link-x64.exe`n"
    }
    Test-Throw 'a short hash is refused' { Format-Sha256Line -Hash 'abc' -Name 'x.exe' }
    Test-Throw 'a path is refused as name' { Format-Sha256Line -Hash ('0' * 64) -Name 'dir/x.exe' }
    $exe = Join-Path $tmp 'teams-ha-link-x64.exe'
    [IO.File]::WriteAllBytes($exe, [Text.Encoding]::ASCII.GetBytes('abc'))
    $written = Write-Sha256File -Path $exe
    $bytes = [IO.File]::ReadAllBytes($written)
    Test-That 'the .sha256 file has the known content, ASCII, no BOM' {
        [Text.Encoding]::ASCII.GetString($bytes) -ceq "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  teams-ha-link-x64.exe`n" -and $bytes[0] -eq 0x62
    }
    # Compared on Linux only, where release.yml runs it: on Windows, Git's sha256sum marks
    # binary mode with "*".
    $sha256sum = Get-Command sha256sum -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($IsLinux -and $sha256sum) {
        Push-Location $tmp
        try { $expected = (& $sha256sum.Source 'teams-ha-link-x64.exe' | Out-String) -replace "`r", '' } finally { Pop-Location }
        Test-That 'identical to sha256sum (as in release.yml)' { [Text.Encoding]::ASCII.GetString($bytes) -ceq $expected }
    }
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force
}

# --- DependentLoadFlags --------------------------------------------------------------------
Test-That 'PE32+ with 0x800' { (Get-DependentLoadFlag -Bytes (Get-TestPe $true 0x800)) -eq 0x800 }
Test-That 'PE32 with 0x800' { (Get-DependentLoadFlag -Bytes (Get-TestPe $false 0x800)) -eq 0x800 }
Test-That 'PE32+ with 0' { (Get-DependentLoadFlag -Bytes (Get-TestPe $true 0)) -eq 0 }
Test-That 'a load configuration too small for the field reads 0' {
    (Get-DependentLoadFlag -Bytes (Get-TestPe $true 0x800 0x40)) -eq 0
}
Test-That 'no load configuration reads 0' { (Get-DependentLoadFlag -Bytes (Get-TestPe $true 0x800 0x140 $true)) -eq 0 }
Test-Throw 'not a PE file' { Get-DependentLoadFlag -Bytes ([byte[]]::new(0x100)) }

# --- PE Machine ----------------------------------------------------------------------------
Test-That 'x64 Machine is read' { (Get-PeMachine -Bytes (Get-TestPe $true 0x800 0x140 $false 0x8664)) -eq 0x8664 }
Test-That 'ARM64 Machine is read' { (Get-PeMachine -Bytes (Get-TestPe $true 0x800 0x140 $false 0xAA64)) -eq 0xAA64 }
Test-That 'the x64 asset must be AMD64' { (Get-ExpectedMachine -Name 'teams-ha-link-x64.exe') -eq 0x8664 }
Test-That 'the arm64 asset must be ARM64' { (Get-ExpectedMachine -Name 'teams-ha-link-arm64.exe') -eq 0xAA64 }
Test-That 'another name has no expected Machine' { $null -eq (Get-ExpectedMachine -Name 'other.exe') }

# --- published fingerprints ----------------------------------------------------------------
foreach ($doc in 'README.md', 'SECURITY.md', 'docs/CODESIGNING.md') {
    $text = Get-Content -LiteralPath (Join-Path $root $doc) -Raw
    Test-That "$doc publishes the certificate SHA-256" { $text.Contains($pinned.Sha256) }
    Test-That "$doc publishes the certificate subject" { $text.Contains($pinned.Subject) }
}

if ($script:failures.Count) {
    $script:failures | ForEach-Object { Write-Output "FAIL: $_" }
    throw "Code-signing self-test: $($script:failures.Count) check(s) failed, $script:passed passed."
}
Write-Output "Code-signing self-test: all $script:passed checks passed."
