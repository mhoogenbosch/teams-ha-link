# Code signing

Teams HA Link releases can be Authenticode-signed with a **Certum Open Source Code Signing in
the Cloud** certificate. The private key never leaves Certum's cloud HSM. The release
workflow reaches it through SimplySign Desktop, which presents the cloud key to Windows as a
virtual smart card.

**Status:** prepared, not active. The certificate was issued on 20-12-2026 and is committed
as [`docs/codesign/certum-2026.pem`](codesign/certum-2026.pem). Signing is off until the
repository variable `CODESIGN` is set to `true`. Automatic login to SimplySign Desktop is not
implemented yet (see [TODO 1](#open-points-todo)), so for now the signing job stops with an
error before it signs anything. Until signing works, releases are unsigned, exactly as
before, and the release notes say so.

A Nederlandse samenvatting staat [onderaan](#nederlands).

## The certificate

| | |
|---|---|
| Subject | `CN=Open Source Developer Bernardus M. Hoogenbosch, O=Open Source Developer, S=Gelderland, C=NL` |
| Issuer | `CN=Certum Code Signing 2021 CA, O=Asseco Data Systems S.A., C=PL` |
| Valid | 20-12-2026 to 20-12-2027 |
| Key | RSA 3072, in Certum's cloud HSM (SimplySign); it cannot be exported |
| SHA-1 thumbprint | `048AD0882D4AB267768627DF5155993297E30FB0` |
| SHA-256 fingerprint | `5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B` |

The PEM holds only the public certificate, so it is safe to publish. The thumbprints are not
secrets either. The workflow derives both from the PEM (`Certificate.ps1`), so there is no
copy to keep in sync: `signtool` picks the certificate by its SHA-1, and every signed exe must
carry a signer certificate with the PEM's SHA-256. CI checks on every PR that the file holds
exactly one code-signing certificate and no private key.

## What is signed, and how

- Both release exes, `teams-ha-link-x64.exe` and `teams-ha-link-arm64.exe`, are signed.
  Authenticode embeds the signature in a non-executable part of the PE file, so the x64
  `signtool` on the x64 runner also signs the ARM64 exe. This was checked on 16-12-2026: an
  x64 Windows machine signed the ARM64 build (PE machine type `0xAA64`) with a throwaway
  certificate, and the signature verified apart from the untrusted test root.
- In `.github/workflows/release.yml`, with `CODESIGN=true`:
  1. `build` builds and checks the exes as always (hardening flags, `DependentLoadFlags`).
  2. `sign` signs both exes and checks each signature (see the table below).
  3. `signed-check` checks the signed files again in a job without secrets: the signature,
     the certificate and the RFC 3161 timestamp, and that `DependentLoadFlags` is still
     `0x800`.
  4. `attest` (build provenance) and `checksums` (the `.sha256` files) then work on the
     **signed** files, so the published hashes and attestations belong to what you
     download.
- The `sign` job uses the GitHub environment `codesign`, which deploys only from `v*` tags.
  Only that job can read the secrets; the build jobs never see them. It runs no Cargo build
  scripts and no third-party actions besides checkout and the artifact actions. It only runs
  the scripts in `.github/scripts/codesign/`, SimplySign Desktop (pinned hash and signer) and
  `signtool` from the Windows SDK on the runner.
- With `CODESIGN=true`, `sign` and `signed-check` must succeed, or nothing is attested,
  hashed or published. There is no fallback to an unsigned release.

The scripts:

| Script | What it does |
|---|---|
| `Totp.ps1` | RFC 6238 TOTP from an `otpauth://totp/...` URI (secret, algorithm, digits, period). Run `-SelfTest` to check it against the RFC 6238 test vectors (runs in CI on every PR). |
| `Certificate.ps1` | Loads the committed PEM and derives its SHA-1 and SHA-256. Reads the RFC 3161 timestamp token from a signed exe. `Assert-PinnedSignature` fails unless `signtool verify /pa /v` passes, the signature is `Valid`, the signer's SHA-256 equals the PEM's, and an RFC 3161 timestamp is present. |
| `Connect-SimplySign.ps1` | Downloads SimplySign Desktop from Certum, checks the pinned SHA-256 and that the installer is validly signed by Asseco Data Systems S.A., installs it silently, starts it, logs in (TODO 1), and waits until the committed certificate is in `Cert:\CurrentUser\My`. |
| `Sign-File.ps1` | `signtool sign /fd SHA256 /tr http://time.certum.pl /td SHA256 /sha1 <thumbprint from the PEM>`, then `Assert-PinnedSignature`. |
| `Test-Signature.ps1` | `Assert-PinnedSignature` for given files, without secrets (the `signed-check` job). `-SelfTest` checks the checker on a file that is already signed (runs in CI on every PR). |

Secrets reach the scripts only through environment variables, never on a command line or in a
file. GitHub masks secret values in logs. The scripts also mask the values they derive with
`::add-mask::` and never print a secret or a TOTP code.

## One-time setup

Run these commands yourself. Each `gh secret set` asks for the value, so it never lands in your
shell history or passes through anyone else.

1. **Capture the otpauth URI before you scan the QR code.** When Certum shows the QR code to
   activate the SimplySign mobile app, decode it first. For example, save the image and read
   it with a QR decoder that runs offline, or scan it with a password manager that shows the
   raw value. Expect a value that starts with `otpauth://totp/`.
   - Store this value only as the GitHub secret. Then scan the same QR code with the
     SimplySign app, so you can still log in by hand.
   - **TODO 2:** Certum's documentation does not say what the QR code contains. Check that it
     is an `otpauth://totp/` URI and note its algorithm, digits and period. `Totp.ps1` reads
     all three, so any standard combination works.
2. **The environment.** `codesign` exists already and deploys only from tags `v*` (Settings →
   Environments). Optionally add yourself as a required reviewer: each release then waits for
   one click before the signing job gets the secrets.
3. **The secrets**, as environment secrets of `codesign`, not repository secrets:

   ```powershell
   gh secret set CERTUM_EMAIL --env codesign -R mhoogenbosch/teams-ha-link
   gh secret set CERTUM_OTPAUTH --env codesign -R mhoogenbosch/teams-ha-link
   ```

   `CERTUM_EMAIL` is the SimplySign account e-mail. `CERTUM_OTPAUTH` is the full
   `otpauth://totp/...` URI from step 1. Only if the card turns out to need a PIN (TODO 3):

   ```powershell
   gh secret set CERTUM_PIN --env codesign -R mhoogenbosch/teams-ha-link
   ```

   Without that secret the scripts simply have no PIN. The thumbprint is no longer a secret:
   a `CERTUM_THUMBPRINT` secret from an earlier draft is not used and can be deleted with
   `gh secret delete CERTUM_THUMBPRINT --env codesign -R mhoogenbosch/teams-ha-link`.
   Check the names (not the values) with `gh secret list --env codesign -R mhoogenbosch/teams-ha-link`.
4. **Turn it on** once TODO 1 is done:

   ```powershell
   gh variable set CODESIGN --body true -R mhoogenbosch/teams-ha-link
   ```

   Turn it off again with `gh variable delete CODESIGN -R mhoogenbosch/teams-ha-link`.

## Verifying a download

In PowerShell:

```powershell
$sig = Get-AuthenticodeSignature .\teams-ha-link-x64.exe
$sig.Status                                   # Valid
$sig.SignerCertificate.Subject                # CN=Open Source Developer Bernardus M. Hoogenbosch, ...
$sig.SignerCertificate.GetCertHashString('SHA256')
# 5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B
$sig.TimeStamperCertificate.Subject           # the timestamp authority
```

With the Windows SDK installed:

```powershell
signtool verify /pa /v .\teams-ha-link-x64.exe
```

The `.sha256` files and the build attestation are made from the signed exes, so
`Get-FileHash` and `gh attestation verify <file> -R mhoogenbosch/teams-ha-link` must still
match.

## Rotation and revocation

- **Certificate renewed or replaced:** commit the new public certificate as
  `docs/codesign/certum-<year>.pem`, point the three `-CertificatePath` arguments in
  `release.yml` and the checks in `ci.yml` at it, and update the table above. No secret
  changes. Exes signed earlier stay valid, because each signature has an RFC 3161 timestamp.
- **TOTP seed changed** (new phone, new activation): capture the new `otpauth://` URI before
  scanning, as in setup step 1, and update `CERTUM_OTPAUTH`.
- **Secret leaked, or suspected:**
  1. Remove the `CODESIGN` variable, so no release job uses the secrets.
  2. Delete the secrets (`gh secret delete <name> --env codesign -R mhoogenbosch/teams-ha-link`).
  3. Ask Certum to revoke the certificate and to reset the SimplySign account or token.
  4. Look for unexpected signatures with your certificate, for example a VirusTotal search
     by signer.
  5. Note it in the changelog under Security.
- **Updating SimplySign Desktop:** change `$InstallerUrl`, `$InstallerSha256` and the version
  comment in `Connect-SimplySign.ps1` together. Take the URL from Certum's software page.
  Compute the hash yourself (`Get-FileHash`), and check that
  `Get-AuthenticodeSignature` shows a valid signature by Asseco Data Systems S.A.

## Open points (TODO)

These need the real certificate or account, or could not be verified from official
documentation. They are left open on purpose, not guessed.

1. **Automatic login to SimplySign Desktop.** Certum documents only the interactive login:
   1. Right-click the tray icon.
   2. Choose "Connect to SimplySign".
   3. Enter the user name and the token from the mobile app.
   4. Click OK.

   Certum documents no command-line or API login. `Connect-SimplySign.ps1` therefore stops
   with an error at this step. To implement it, first check with the real account how the
   login window can be reached and filled in on a runner (for example with Windows UI
   Automation), and how long a session stays valid. Implement it only from that check or
   from new Certum documentation.
2. **QR code content.** Confirm that it is an `otpauth://totp/` URI, with its algorithm,
   digits and period (setup step 1).
3. **Card type.** The certificate is known now (see above). Still open: whether the
   SimplySign card asks for a PIN when signing. Certum's manual says PIN cards show a PIN window at the first signature and
   pinless cards sign directly. A PIN window would block CI, so it must be pinless, or the
   PIN must be handled too: the optional `CERTUM_PIN` secret is already passed to the login
   step for that case.
4. **Installer signer certificate.** The pinned MSI is signed with a certificate valid until
   28-12-2026, and the signature is timestamped (Certum Timestamp 2026). Windows keeps
   accepting a timestamped signature after the certificate expires. If a runner ever reports
   it as invalid, re-check this.

## Sources

Checked on 16-12-2026.

- Certum, software downloads (SimplySign Desktop for Windows, 64-bit MSI 9.4.4.92):
  <https://support.certum.eu/en/cert-offer-software-and-libraries/>
- Certum, "Code Signing in the Cloud – Signing in Signtool and Jarsigner", ver. 1.1. It
  covers the login via the tray icon, the certificate list and thumbprint, the `signtool
  sign /sha1 … /tr http://time.certum.pl /td sha256 /fd sha256` example, PIN and pinless
  cards, and `signtool verify /pa /all`:
  <https://files.certum.eu/documents/manual_en/CS-Code_Signing_in_the_Cloud_Signtool_jarsigner_signing.pdf>
- Certum, activation instructions (SimplySign mobile app, QR code, login with an OTP token):
  <https://files.certum.eu/documents/repsitory/7-doc-templates/CodeSigning-SimplySign-Instructions-for-activation-and-installation.pdf>
  and the Open Source variant:
  <https://www.files.certum.eu/documents/manual_en/CS-Open_Source_Code_Signing_in_the_cloud_Certificate_activation.pdf>
- Installer facts, checked by downloading and installing the MSI in a test VM:
  - SHA-256 `8ec420fc27798b86078b7bd02fe7152097e1b3005bab51820eaca8e57df84da3`.
  - Authenticode signature valid, signer CN "Asseco Data Systems S.A.", issuer "Certum
    Extended Validation Code Signing 2021 CA".
  - `msiexec /i … /quiet /norestart` installs it with exit code 0 to
    `C:\Program Files\Certum\SimplySign Desktop\SimplySignDesktop.exe`.
- Microsoft, SignTool (options `/fd`, `/tr`, `/td`, `/sha1`, the default `My` store of the
  current user, `verify /pa`, the Windows SDK location):
  <https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool>
- Microsoft, Authenticode (the signature sits in a non-executable part of the file):
  <https://learn.microsoft.com/en-us/windows-hardware/drivers/install/authenticode>
- Microsoft, time stamping. Signatures stay verifiable after the certificate expires, and
  RFC 3161 with `/tr` and `/td SHA256` is recommended:
  <https://learn.microsoft.com/en-us/windows/win32/seccrypto/time-stamping-authenticode-signatures>
- GitHub runner images. `windows-latest` is Windows Server 2025 with Windows SDK 10.0.26100.0
  and PowerShell 7.6. `ubuntu-latest` has PowerShell 7.6 and PSScriptAnalyzer 1.25.0:
  - <https://github.com/actions/runner-images/blob/main/README.md>
  - <https://github.com/actions/runner-images/blob/main/images/windows/Windows2025-VS2026-Readme.md>
  - <https://github.com/actions/runner-images/blob/main/images/ubuntu/Ubuntu2604-Readme.md>
- GitHub Actions:
  - Environments, tag rules and environment secrets: <https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments>
  - The `vars` context in `jobs.<id>.if` (empty string when unset): <https://docs.github.com/en/actions/reference/workflows-and-actions/contexts>
  - `::add-mask::`: <https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-commands>
- TOTP:
  - RFC 6238 (including the appendix B test vectors): <https://www.rfc-editor.org/rfc/rfc6238>
  - RFC 4226 (dynamic truncation): <https://www.rfc-editor.org/rfc/rfc4226>
  - RFC 4648 (Base32): <https://www.rfc-editor.org/rfc/rfc4648>
  - The `otpauth://` key URI format: <https://github.com/google/google-authenticator/wiki/Key-Uri-Format>

## Nederlands

- **Wat:** de exe's voor x64 en ARM64 kunnen een digitale handtekening (Authenticode) krijgen
  met een Certum Open Source-certificaat. De sleutel staat in de cloud van Certum en wordt
  via SimplySign Desktop gebruikt. Het openbare certificaat staat in
  `docs/codesign/certum-2026.pem` (SHA-256 `5752D13A…990B`, geldig tot 20-12-2027).
- **Status:** voorbereid, nog niet actief. Zonder repository-variabele `CODESIGN=true`
  blijven releases ongetekend, net als nu, en dat staat in de release-notes. Automatisch
  inloggen in SimplySign Desktop is nog niet gebouwd (TODO 1), omdat Certum alleen het
  inlogvenster documenteert.
- **Eenmalig instellen:**
  1. Lees de QR-code uit vóór je hem scant, en bewaar de `otpauth://`-waarde.
  2. Zet de geheimen zelf in de environment `codesign` (de opdracht vraagt om de waarde):
     `gh secret set CERTUM_EMAIL --env codesign -R mhoogenbosch/teams-ha-link`, idem
     `CERTUM_OTPAUTH`, en alleen bij een kaart met pincode `CERTUM_PIN`.
  3. Zet ondertekenen aan: `gh variable set CODESIGN --body true -R mhoogenbosch/teams-ha-link`.
- **Controleren:** `Get-AuthenticodeSignature .\teams-ha-link-x64.exe` moet `Valid` geven,
  met het certificaat hierboven. De `.sha256`-bestanden en de attestatie horen bij de
  ondertekende exe's.
- **Uitlekken:**
  1. Haal `CODESIGN` weg.
  2. Wis de geheimen.
  3. Laat Certum het certificaat intrekken.
  4. Vermeld het onder Beveiliging in de changelog.
