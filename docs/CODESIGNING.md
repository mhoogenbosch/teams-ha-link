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
Release tags `v*` cannot be deleted or moved (a repository ruleset without bypass). The release
workflow only makes drafts, so the exes are signed between "draft" and "publish".

Before the tag, check the [pin list](#pin-list-in-the-app): if the certificate expires
within three months (the current one on 20-12-2027) or a new one is on its way, this release
must already carry the new certificate's pin. Otherwise installed apps cannot update to the
first release signed with the new certificate by themselves.

1. **Tag.** Push the tag `vX.Y.Z` on main. `release.yml` checks, tests and builds, writes the
   build attestation of the unsigned exes, and creates a draft release with the exes, their
   `.sha256` files and the release notes.
2. **Log in to SimplySign Desktop** on the signing machine, with a code from the SimplySign
   mobile app.
3. **Sign.** In a PowerShell 7 window, in a checkout of main:

   ```powershell
   ./scripts/sign-release.ps1 -Tag vX.Y.Z -DryRun   # optional: sign and verify, no upload
   ./scripts/sign-release.ps1 -Tag vX.Y.Z
   ```

   The script:
   - refuses unless the release is a draft;
   - downloads `teams-ha-link-x64.exe` and `teams-ha-link-arm64.exe` into a new work folder;
   - checks each before signing: not signed yet, the right PE Machine for its name (`0x8664`
     for x64, `0xAA64` for arm64), and its build attestation from `release.yml` at that tag
     (`gh attestation verify --signer-workflow mhoogenbosch/teams-ha-link/.github/workflows/release.yml
     --source-ref refs/tags/vX.Y.Z`), so only what CI built gets signed;
   - signs each with `signtool sign /sha1 <thumbprint> /fd sha256 /tr http://time.certum.pl
     /td sha256 /d "Teams HA Link" /du https://github.com/mhoogenbosch/teams-ha-link /v`;
   - verifies each: `signtool verify /pa`, the signer's SHA-256 equals the PEM's, an RFC 3161
     timestamp from Certum is present, `DependentLoadFlags` is still `0x800`, and the PE
     Machine;
   - writes new `.sha256` files in exactly the format of `release.yml`;
   - uploads the exes and `.sha256` files to the draft with `--clobber`, downloads them again
     and compares;
   - prints a summary with the SHA-256 of each unsigned (attested) and signed exe, ready to
     paste into the release notes or a PR.

   `-DryRun` signs and verifies but does not upload; the signed files stay in the work folder.
   Upload them later with `-Resume <work folder>`, which checks them again first and needs no
   SimplySign login. If the upload or the comparison afterwards fails, the script keeps the
   work folder and prints both `-Resume` and the plain `gh release upload … --clobber` command.

   The repository and the timestamp server are fixed in the script. `signtool` defaults to
   `%USERPROFILE%\Tools\sdk-buildtools\x64\signtool.exe` (the
   Microsoft.Windows.SDK.BuildTools NuGet package). Use `-SignTool <path>` for another one; if
   the default does not exist, the script uses `signtool.exe` on PATH, then an installed
   Windows SDK. The script never asks for SimplySign credentials.

   **Logged in or not:** before signing, the script only checks that the certificate is in
   `Cert:\CurrentUser\My` with a private key. That shows that SimplySign Desktop has
   registered the certificate, not that the session is still logged in. If it is not,
   `signtool sign` fails; the script shows signtool's full output and, for the usual errors,
   says "log in to SimplySign Desktop first".
4. **Log out of SimplySign Desktop** right after signing.
5. **Attest the signed files:**

   ```powershell
   gh workflow run attest-signed.yml -R mhoogenbosch/teams-ha-link -f tag=vX.Y.Z
   ```

   `attest-signed.yml` runs only from main. It checks that the release is a draft and that the
   tag is on main, downloads the draft's exes and checks their `.sha256` files. On a Windows
   runner it checks each exe with the same checks as the signing script. Then it writes a build
   attestation for the signed files. The attestation of the unsigned build stays as it is.
6. **Check the draft before publishing.** This is required:

   ```powershell
   ./scripts/check-draft.ps1 -Tag vX.Y.Z
   ```

   It downloads both exes and their `.sha256` files from the draft into a new temp folder and
   runs `Test-Signature.ps1`'s checks on each. It checks the `.sha256` files and verifies each
   exe's attestation from `attest-signed.yml` on main. It also confirms that the latest
   attest-signed run for the tag is green. It exits non-zero if anything is wrong.
7. **Publish** the draft on GitHub.

### Known limit: what binds the signed exe to the CI build

Signing changes the file, so the signed exe has a different SHA-256 from the build that
`release.yml` attested. `attest-signed.yml` attests the signed exe, but it cannot see the
unsigned build any more. The link between the two is the signing script's check of the build
attestation **before** it signs. Only files that `release.yml` built at that tag get signed.
The release notes list the unsigned build's SHA-256 per architecture, and the script prints
both hashes. Anyone with the unsigned build can check it against the release workflow's
attestation.

### If something goes wrong

A v* tag cannot be deleted or moved, so the fix happens within the same tag, or with a new
version.

- **Recreate the draft from the original build.** Delete the draft release, keeping the tag:
  `gh release delete vX.Y.Z -R mhoogenbosch/teams-ha-link --yes`, without `--cleanup-tag`.
  Then rerun only the publish job of the original release run:

  ```powershell
  $run = gh run list -R mhoogenbosch/teams-ha-link --workflow release.yml --branch vX.Y.Z -L 1 --json databaseId --jq '.[0].databaseId'
  $job = gh run view $run -R mhoogenbosch/teams-ha-link --json jobs --jq '.jobs[] | select(.name == "Publish draft release") | .databaseId'
  gh run rerun $run --job $job -R mhoogenbosch/teams-ha-link
  ```

  The publish job works only from that run's artifacts: the same unsigned exes, `.sha256`
  files and build attestation. It also works when the draft still exists, because it replaces
  a draft for the tag; it never touches a published release. Then sign again from step 2.
  GitHub allows reruns up to 30 days after the original run.
- **Fallback: bump the version.** If the build itself is wrong, or the run is older than 30
  days, add a changelog fragment, raise the version, and release `vX.Y.(Z+1)` from step 1.
  Leave the broken draft unpublished, or delete it.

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
checks of the signing script, including the timestamp, `DependentLoadFlags` and the PE Machine.

The attestation of the signed exe:

```powershell
gh attestation verify .\teams-ha-link-x64.exe -R mhoogenbosch/teams-ha-link --signer-workflow mhoogenbosch/teams-ha-link/.github/workflows/attest-signed.yml --source-ref refs/heads/main
```

The attestation of the unsigned build, which the release notes list by SHA-256:

```powershell
gh attestation verify <unsigned exe> -R mhoogenbosch/teams-ha-link --signer-workflow mhoogenbosch/teams-ha-link/.github/workflows/release.yml --source-ref refs/tags/vX.Y.Z
```

The `.sha256` files are made from the signed exes, so `Get-FileHash` must match them as well.

## Pin list in the app

The app's updater (see [SECURITY.md](../SECURITY.md#the-update-path)) only installs an exe
whose signer certificate has a SHA-256 on a list built into the app: `SIGNER_PINS` in
`app/src/core/update.rs`. A valid signature by any other certificate is refused, also one by
a later Certum certificate for the same name. The list holds one entry per file in
`docs/codesign/*.pem`; a unit test fails when the two differ.

Today the list holds one pin: `certum-2026.pem`, SHA-256
`5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B`, valid to 20-12-2027.

**Renewal procedure (decided 23-12-2026, not to be reopened).** A running app only trusts the
pins it was built with. So the new pin has to reach the users one release *before* the first
release that is signed with the new certificate:

1. Renew the certificate at Certum well before 20-12-2027, so the new public certificate is
   available while the old one is still valid.
2. Commit it as `docs/codesign/certum-<year>.pem` and add its SHA-256 to `SIGNER_PINS`, next
   to the old one, in the same PR (the unit test demands both).
3. Release that version **signed with the old certificate**, before the old one expires.
   Installed apps update to it as usual and from then on accept both certificates.
4. Switch the signing scripts to the new certificate (see below) and release the next
   version signed with it. Apps that took step 3 update to it by themselves.
5. Remove the old pin and PEM in a later release, once no release still to be published is
   signed with it.

An app that missed the release of step 3 (for example a PC that was off for months) refuses
the newer release and keeps running; its user updates once by hand (manual, "Updating by
hand"). The same holds for any release before the updater existed (up to 0.2.x).

## Rotation and revocation

- **Certificate renewed or replaced:** first follow the [renewal procedure](#pin-list-in-the-app)
  for the updater's pin list. Commit the new public certificate as
  `docs/codesign/certum-<year>.pem`, point `CodeSigning.ps1`'s callers (`sign-release.ps1`,
  `check-draft.ps1`, `Test-Signature.ps1`, `SelfTest.ps1`, `attest-signed.yml`, `release.yml`)
  at it, and update
  the subject and SHA-256 here, in the README and in SECURITY.md (CI fails until they match).
  Exes signed earlier stay valid, because each signature has an RFC 3161 timestamp.
- **Key or account compromised, or suspected:** ask Certum to revoke the certificate and to
  reset the SimplySign account. The updater checks revocation, so a revoked certificate stops
  automatic updates signed with it wherever Windows can reach Certum's revocation
  information; release a version with the compromised pin removed as soon as there is a new
  certificate. Look for unexpected signatures with the certificate, for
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
- GitHub, re-running workflows and jobs (up to 30 days after the run):
  <https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs>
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
     heeft gebouwd, controleert het resultaat en zet het terug in het concept. `-DryRun`
     ondertekent zonder te uploaden; `-Resume <map>` uploadt later.
  4. Direct uitloggen uit SimplySign Desktop.
  5. `gh workflow run attest-signed.yml -R mhoogenbosch/teams-ha-link -f tag=vX.Y.Z` uitvoeren.
  6. `./scripts/check-draft.ps1 -Tag vX.Y.Z` moet slagen (verplicht).
  7. Publiceren.

  Controleer vóór de tag de pinlijst: verloopt het certificaat binnen drie maanden, dan moet
  deze release de pin van het nieuwe certificaat al bevatten.
- **Pinlijst in de app (updater):** de app installeert alleen een update waarvan het
  certificaat van de ondertekenaar in `SIGNER_PINS` (`app/src/core/update.rs`) staat, één pin
  per bestand in `docs/codesign/*.pem`. Bij verlenging (besluit 23-12-2026): de release
  vóór de eerste release met het nieuwe certificaat, nog ondertekend met het oude, voegt de
  nieuwe pin toe. Daarna volgt de release met het nieuwe certificaat; de oude pin gaat er
  later uit. Een app die die tussenrelease mist, werk je één keer met de hand bij.
- **Mis gegaan?** Een v*-tag kan niet weg. Verwijder het concept (zonder de tag), draai alleen de
  publish-job van de oorspronkelijke release-run opnieuw (`gh run rerun <run> --job <job>`, binnen
  30 dagen) en onderteken opnieuw. Anders: versie ophogen.
- **Controleren:** `Get-AuthenticodeSignature .\teams-ha-link-x64.exe` moet `Valid` geven, met
  het certificaat hierboven. Of klik met rechts op de exe → **Eigenschappen → Digitale
  handtekeningen**. De herkomst:
  `gh attestation verify <bestand> -R mhoogenbosch/teams-ha-link --signer-workflow mhoogenbosch/teams-ha-link/.github/workflows/attest-signed.yml --source-ref refs/heads/main`.
