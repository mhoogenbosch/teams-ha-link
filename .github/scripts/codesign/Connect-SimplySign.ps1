#Requires -Version 7.0
<#
.SYNOPSIS
    Installs Certum SimplySign Desktop on a CI runner, logs in and waits for the signing
    certificate to appear in Cert:\CurrentUser\My.

.DESCRIPTION
    Steps:
      1. Download the pinned SimplySign Desktop MSI from Certum, check its SHA-256 and its
         Authenticode signature (valid, signed by Asseco Data Systems S.A., Certum's owner).
      2. Install it silently with msiexec.
      3. Start SimplySign Desktop and log in with e-mail plus a TOTP code.
      4. Wait until the committed certificate (same SHA-1 and SHA-256 as the PEM given
         with -CertificatePath) is in Cert:\CurrentUser\My.

    Step 3 is NOT automated yet: Certum documents only the interactive login dialog (tray
    icon, "Connect to SimplySign", user name plus token, OK), and no command-line or API
    login. Until that is verified with the real account (docs/CODESIGNING.md, TODO 1), the
    script stops with an error at that point, so a release can never be published as
    "signed" by accident. Steps 1, 2 and 4 are verified.

    Inputs come from environment variables so they never appear on a command line:
      CERTUM_EMAIL       SimplySign account e-mail
      CERTUM_OTPAUTH     otpauth://totp/... URI from the activation QR code
      CERTUM_PIN         optional; only if the SimplySign card turns out to need a PIN
                         (docs/CODESIGNING.md, TODO 3). Empty or absent is fine.
    The certificate thumbprint is not a secret: it is derived from the committed PEM.

    Sources: see docs/CODESIGNING.md ("Sources").
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $CertificatePath,
    [ValidateRange(10, 900)] [int] $TimeoutSeconds = 180
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

# Pinned installer: the 64-bit MSI linked from
# https://support.certum.eu/en/cert-offer-software-and-libraries/ (checked 2026-12-16).
# Update URL, hash and version together; see docs/CODESIGNING.md ("Updating SimplySign").
$InstallerUrl = 'https://files.certum.eu/software/SimplySignDesktop/Windows/9.4.4.92/SimplySignDesktop-9.4.4.92-64-bit-en.msi'
$InstallerSha256 = '8EC420FC27798B86078B7BD02FE7152097E1B3005BAB51820EACA8E57DF84DA3'
$InstallerSignerCN = 'Asseco Data Systems S.A.'
$InstallDir = Join-Path $env:ProgramFiles 'Certum\SimplySign Desktop'

function Get-RequiredEnv([string] $Name) {
    $value = [Environment]::GetEnvironmentVariable($Name)
    if ([string]::IsNullOrWhiteSpace($value)) { throw "Environment variable $Name is not set." }
    return $value
}

function Get-CnFromSubject([string] $Subject) {
    $m = [regex]::Match($Subject, '(?:^|,\s*)CN=("(?:[^"]|"")*"|[^,]*)')
    if (-not $m.Success) { return '' }
    return $m.Groups[1].Value.Trim('"')
}

# --- inputs ---------------------------------------------------------------------------
$email = Get-RequiredEnv 'CERTUM_EMAIL'
$otpauth = Get-RequiredEnv 'CERTUM_OTPAUTH'
$pin = [Environment]::GetEnvironmentVariable('CERTUM_PIN')
if ([string]::IsNullOrEmpty($pin)) { $pin = $null }
. (Join-Path $PSScriptRoot 'Certificate.ps1')
$pinned = Get-PinnedCertificate -Path $CertificatePath
$thumbprint = $pinned.Sha1
# GitHub masks secrets already; mask the normalised forms as well.
Write-Output "::add-mask::$email"
if ($pin) { Write-Output "::add-mask::$pin" }
. (Join-Path $PSScriptRoot 'Totp.ps1')
$null = ConvertFrom-OtpAuthUri -Uri $otpauth   # fail early on a malformed URI, before installing

# --- 1. download and check the installer ----------------------------------------------
$tempRoot = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$msi = Join-Path $tempRoot 'SimplySignDesktop.msi'
Write-Output "Downloading SimplySign Desktop from $InstallerUrl"
Invoke-WebRequest -Uri $InstallerUrl -OutFile $msi -UseBasicParsing
$actual = (Get-FileHash -Path $msi -Algorithm SHA256).Hash
if ($actual -ne $InstallerSha256) {
    throw "SimplySign Desktop installer hash mismatch: expected $InstallerSha256, got $actual."
}
$sig = Get-AuthenticodeSignature -FilePath $msi
if ($sig.Status -ne 'Valid') { throw "SimplySign Desktop installer signature is not valid: $($sig.Status)." }
$signerCn = Get-CnFromSubject $sig.SignerCertificate.Subject
if ($signerCn -ne $InstallerSignerCN) {
    throw "SimplySign Desktop installer is signed by '$signerCn', expected '$InstallerSignerCN'."
}
Write-Output "Installer verified: SHA-256 pinned, signed by $signerCn."

# --- 2. silent install ------------------------------------------------------------------
$log = Join-Path $tempRoot 'SimplySignDesktop-install.log'
$p = Start-Process -FilePath 'msiexec.exe' -Wait -PassThru -ArgumentList @(
    '/i', "`"$msi`"", '/quiet', '/norestart', '/l*v', "`"$log`"")
if ($p.ExitCode -notin 0, 3010) { throw "SimplySign Desktop installation failed with exit code $($p.ExitCode)." }
$exe = Join-Path $InstallDir 'SimplySignDesktop.exe'
if (-not (Test-Path $exe)) { throw "SimplySign Desktop was not found at $exe after installation." }
Write-Output 'SimplySign Desktop installed.'

# --- 3. start and log in ------------------------------------------------------------------
if (-not (Get-Process -Name 'SimplySignDesktop' -ErrorAction SilentlyContinue)) {
    Start-Process -FilePath $exe | Out-Null
}

function Invoke-SimplySignLogin {
    <#
    TODO 1 (docs/CODESIGNING.md): log in with $email and a TOTP code from $otpauth.
    Certum documents only the interactive dialog. When this is implemented, generate the
    code with Get-TotpFromUri, mask it with ::add-mask:: before anything else, and never
    pass it on a command line. If the card needs a PIN (TODO 3), $pin holds it (already
    masked) and is $null when the optional CERTUM_PIN secret is not set.
    #>
    throw ('Automatic SimplySign Desktop login is not implemented yet: Certum documents ' +
        'only the interactive login dialog. See docs/CODESIGNING.md, TODO 1. Nothing was signed.')
}
Invoke-SimplySignLogin

# --- 4. wait for the certificate ----------------------------------------------------------
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$cert = $null
while ((Get-Date) -lt $deadline) {
    $cert = Get-ChildItem -Path 'Cert:\CurrentUser\My' |
        Where-Object {
            $_.Thumbprint -eq $thumbprint -and
            $_.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256) -eq $pinned.Sha256
        } |
        Select-Object -First 1
    if ($cert) { break }
    Start-Sleep -Seconds 3
}
if (-not $cert) {
    throw "The signing certificate did not appear in Cert:\CurrentUser\My within $TimeoutSeconds s."
}
if ($cert.NotAfter -le (Get-Date)) { throw "The signing certificate expired on $($cert.NotAfter.ToString('yyyy-MM-dd'))." }
Write-Output "Signing certificate available (valid until $($cert.NotAfter.ToString('yyyy-MM-dd')))."
