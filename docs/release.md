# Release checklist

Maintainer notes. FlyHighScaling ships unsigned for now, and an unsigned
exe that captures windows and loads a DLL is exactly what Defender,
SmartScreen and Smart App Control are suspicious of. The exe carries
VERSIONINFO and a manifest (generated from `Cargo.toml` by `build.rs`),
which helps, but every release still needs the steps below until the
binaries are signed — and the WDSI step even then, if a detection shows.

## Every release

- [ ] Bump `version` in `Cargo.toml`. VERSIONINFO and the manifest
      `assemblyIdentity` follow automatically; check the built exe's
      Properties → Details shows the new version and `FlyHighScaling.exe`
      as Original filename.
- [ ] Build the archive with `scripts/package.ps1` from a clean tree
      (check `git status` yourself; the script does not, and it
      downloads the engine through setup). No packers (UPX etc.) —
      they raise detection rates, not lower them. Signing and
      hashes below are manual steps; the script does neither.
- [ ] If signing is set up: Authenticode-sign **both**
      `FlyHighScaling.exe` and `flyhigh/lib/flyhigh.dll`, SHA-256 digest,
      with an RFC 3161 timestamp (so signatures stay valid after the
      certificate expires). Verify with
      `signtool verify /pa /v FlyHighScaling.exe` (and the DLL).
- [ ] Publish SHA-256 hashes of the zip, the exe and `flyhigh.dll` in
      the release notes, so a reporter can confirm what they ran.
- [ ] Submit the release to Microsoft WDSI as a false positive —
      <https://www.microsoft.com/en-us/wdsi/filesubmission>, "software
      developer" — **every release**, even if the previous one was
      cleared: a new hash starts with no reputation. Submit the exe and
      `flyhigh.dll` separately, with the exact detection name if one is
      known. Ideally submit before announcing and wait for the verdict;
      the cloud verdict then covers users who download afterwards.
- [ ] Smoke-test the zip on a clean Windows 11 VM: first-run SmartScreen
      prompt, and Smart App Control if enabled (SAC has no "run anyway"
      for unsigned/unreputable binaries — that one only signing plus
      reputation fixes).

## Signing options

None is set up yet; in rough order of fit:

- **SignPath Foundation** — free code signing for open-source projects.
  Needs an OSI-approved `LICENSE` in this repo (there is none today), a
  public repository, and the signed artifact built from source in
  GitHub Actions. Open question: the bundled `flyhigh.dll` is built
  from the FlyHigh engine repo (Apache-2.0; model weights CC BY-NC),
  not this one, which may not qualify — the exe could be signed this
  way while the DLL is not, or the engine needs its own arrangement.
  Approval is manual.
- **Azure Artifact Signing** (formerly Trusted Signing) — Microsoft's
  subscription signing service, cheap, cloud HSM included. Individuals
  only in the US/Canada; organizations in more regions. Identity
  validation required; SmartScreen reputation still accrues over time.
- **OV certificate** — from a public CA, private key on an HSM or cloud
  HSM (mandatory since 2023), yearly cost. SmartScreen warns until the
  certificate builds reputation through downloads; keep using the same
  certificate so reputation carries across releases.
- **EV certificate** — no longer worth it for this: since 2024 EV does
  not grant instant SmartScreen reputation, so it behaves like OV here
  at a higher price.

Whichever route: sign exe **and** DLL with the same identity, always
timestamp, and keep the identity stable across releases — reputation
attaches to the signer, not to the file name.

## When a user reports a detection

Ask before guessing; the fix differs per layer:

1. Exact detection name (e.g. `Trojan:Win32/...`) and which file —
   exe or `flyhigh.dll`?
2. SHA-256 of the file they ran — does it match the release notes?
3. Which layer: Defender quarantine/detection, SmartScreen "unknown
   publisher" (has *Run anyway*), or Smart App Control block (doesn't)?
4. Windows version and Defender security-intelligence version
   (Windows Security → Settings → About), and where they downloaded it.

Then submit that exact hash to WDSI (above) if it isn't already cleared,
and tell the user the submission is in — verdicts usually land within a
day or two, after which Defender cloud protection stops flagging it.
