# Code signing

Teams HA Link releases are Authenticode-signed with a **Certum Open Source Code Signing in the
Cloud** certificate. The private key never leaves Certum's cloud HSM. The maintainer reaches it
through SimplySign Desktop, which presents the cloud key to Windows as a virtual smart card.
Signing therefore happens on the maintainer's own Windows machine, after GitHub Actions has
built the release, and never in CI: no signing credential is stored on GitHub.

A Nederlandse samenvatting staat [onderaan](#nederlands).

## The certificate

| | |
|---|---|
| Subject | `CN=Open Source Developer Bernardus M. Hoogenbosch, O=Open Source Developer, S=Gelderland, C=NL` |
| Issuer | `CN=Certum Code Signing 2021 CA, O=Asseco Data Systems S.A., C=PL` |
| Valid | 20-12-2026 to 20-12-2027 |
| Key | RSA 3072, in Certum's cloud HSM (SimplySign); it cannot be exported |
| SHA-256 fingerprint | `5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B` |

The public certificate is [`docs/codesign/certum-2026.pem`](codesign/certum-2026.pem). It is the
one source of truth: the scripts derive the thumbprint for `signtool` and the SHA-256 that every
signed exe must carry from this file (`scripts/codesign/CodeSigning.ps1`), and the release
notes take the publisher name and SHA-256 from it too. CI checks on every PR that the file holds
exactly one code-signing certificate and no private key, and that this page, the README and
SECURITY.md publish the same subject and SHA-256.

## Releasing a signed version

Published releases on GitHub are immutable, but a **draft** can still have its files replaced.
The release workflow only makes drafts, so the exes are signed between "draft" and "publish".

1. **Tag.** Push the tag `vX.Y.Z` on main. `release.yml` checks, tests and builds, writes the
   build attestation of the unsigned exes, and creates a draft release with the exes, their
   `.sha256` files and the release notes.
2. **Log in to SimplySign Desktop** on the signing machine, with a code from the SimplySign
   mobile app. The certificate then appears in `Cert:\CurrentUser\My`.
3. **Sign.** In a PowerShell 7 window, in a checkout of main:

   ```powershell
   ./scripts/sign-release.ps1 -Tag vX.Y.Z -DryRun   # optional: sign and verify, no upload
   ./scripts/sign-release.ps1 -Tag vX.Y.Z
   ```

   The script:
   - refuses unless the release is a draft;
   - downloads `teams-ha-link-x64.exe` and `teams-ha-link-arm64.exe` into a new temp folder;
   - checks each against its build attestation from `release.yml` at that tag, and that it is
     not signed yet, so only what CI built gets signed;
   - signs each with
     `signtool sign /sha1 <thumbprint> /fd sha256 /tr http://time.certum.pl /td sha256 /v`;
   - verifies each: `signtool verify /pa`, the signer's SHA-256 equals the PEM's, an RFC 3161
     timestamp from Certum is present, and `DependentLoadFlags` is still `0x800`;
   - writes new `.sha256` files in exactly the format of `release.yml`;
   - uploads the exes and `.sha256` files to the draft with `--clobber`, downloads them again
     and compares;
   - prints a summary.

   `signtool` defaults to `%USERPROFILE%\Tools\sdk-buildtools\x64\signtool.exe` (the
   Microsoft.Windows.SDK.BuildTools NuGet package). Use `-SignTool <path>` for another one; if
   the default does not exist, the script uses `signtool.exe` on PATH, then an installed
   Windows SDK. If the certificate or its key is missing, the script stops with "log in to
   SimplySign Desktop first". It never asks for SimplySign credentials.
4. **Attest the signed files:**

   ```powershell
   gh workflow run attest-signed.yml -R mhoogenbosch/teams-ha-link -f tag=vX.Y.Z
   ```

   The workflow `attest-signed.yml` runs only from main. It checks that the release is a draft
   and that the tag is on main. It downloads the draft's exes and checks their `.sha256` files.
   On a Windows runner it checks each signature with the same checks as above. Then it writes a
   build attestation for the signed files. The attestation of the unsigned build stays as it
   is.
5. **Verify** a downloaded exe as described below, for both architectures.
6. **Publish** the draft on GitHub.

If something goes wrong before publishing, delete the draft and the tag, fix it, and start
again from step 1. A draft whose exes are already signed is refused by the script.

## Verifying a download

In PowerShell:

```powershell
$sig = Get-AuthenticodeSignature .\teams-ha-link-x64.exe
$sig.Status                                          # Valid
$sig.SignerCertificate.Subject                       # CN=Open Source Developer Bernardus M. Hoogenbosch, ...
$sig.SignerCertificate.GetCertHashString('SHA256')   # 5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B
```

Or right-click the exe → **Properties → Digital Signatures**: the signer is "Open Source
Developer Bernardus M. Hoogenbosch".

In a checkout of this repository, `./scripts/codesign/Test-Signature.ps1 -Path <exe>` runs all
checks of the signing script, including the timestamp and `DependentLoadFlags`.

The build attestation covers the signed file:

```powershell
gh attestation verify .\teams-ha-link-x64.exe -R mhoogenbosch/teams-ha-link
```

The `.sha256` files are made from the signed exes, so `Get-FileHash` must match them as well.

## Rotation and revocation

- **Certificate renewed or replaced:** commit the new public certificate as
  `docs/codesign/certum-<year>.pem`, point `CodeSigning.ps1`'s callers (`sign-release.ps1`,
  `Test-Signature.ps1`, `SelfTest.ps1`, `attest-signed.yml`, `release.yml`) at it, and update
  the subject and SHA-256 here, in the README and in SECURITY.md (CI fails until they match).
  Exes signed earlier stay valid, because each signature has an RFC 3161 timestamp.
- **Key or account compromised, or suspected:** ask Certum to revoke the certificate and to
  reset the SimplySign account. Look for unexpected signatures with the certificate, for
  example a VirusTotal search by signer. Note it in the changelog under Security.

## Sources

- Certum, "Code Signing in the Cloud – Signing in Signtool and Jarsigner": login via the tray
  icon, the certificate list and thumbprint, the `signtool sign /sha1 … /tr http://time.certum.pl
  /td sha256 /fd sha256` example, and `signtool verify /pa`:
  <https://files.certum.eu/documents/manual_en/CS-Code_Signing_in_the_Cloud_Signtool_jarsigner_signing.pdf>
- Microsoft, SignTool: <https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool>
- Microsoft, time stamping (signatures stay verifiable after the certificate expires; RFC 3161
  with `/tr` and `/td SHA256`):
  <https://learn.microsoft.com/en-us/windows/win32/seccrypto/time-stamping-authenticode-signatures>
- Microsoft, PE format (certificate table, load configuration, `DependentLoadFlags`):
  <https://learn.microsoft.com/en-us/windows/win32/debug/pe-format>
- GitHub, immutable releases and draft releases:
  <https://docs.github.com/en/code-security/supply-chain-security/understanding-your-software-supply-chain/immutable-releases>
- GitHub, artifact attestations and `gh attestation verify`:
  <https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations>

## Nederlands

- **Wat:** de exe's voor x64 en ARM64 krijgen een digitale handtekening (Authenticode) met een
  Certum Open Source-certificaat. De sleutel staat in de cloud van Certum en wordt via
  SimplySign Desktop gebruikt, op de pc van de beheerder. Op GitHub staat geen enkel
  ondertekengeheim.
- **Certificaat:** `CN=Open Source Developer Bernardus M. Hoogenbosch, O=Open Source Developer, S=Gelderland, C=NL`,
  SHA-256 `5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B`, geldig tot
  20-12-2027. Het openbare certificaat staat in `docs/codesign/certum-2026.pem`.
- **Release maken:**
  1. Tag pushen. `release.yml` maakt een concept-release.
  2. Inloggen in SimplySign Desktop.
  3. `./scripts/sign-release.ps1 -Tag vX.Y.Z` uitvoeren. Het script ondertekent alleen wat CI
     heeft gebouwd, controleert het resultaat en zet het terug in het concept.
  4. `gh workflow run attest-signed.yml -R mhoogenbosch/teams-ha-link -f tag=vX.Y.Z` uitvoeren.
  5. Controleren.
  6. Publiceren.
- **Controleren:** `Get-AuthenticodeSignature .\teams-ha-link-x64.exe` moet `Valid` geven, met
  het certificaat hierboven. Of klik met rechts op de exe → **Eigenschappen → Digitale
  handtekeningen**. `gh attestation verify <bestand> -R mhoogenbosch/teams-ha-link` controleert
  de herkomst.
