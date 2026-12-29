# Code signing — status and plan

**Current status: unsigned.** Release binaries are not Authenticode
signed, so Windows SmartScreen warns on first run. Verify downloads
against `SHA256SUMS.txt` and the GitHub release asset SHA-256 digest
(the in-app auto-updater does this automatically and refuses
unverified assets). Note the digest proves integrity against
GitHub's copy, not publisher authenticity — signing is that layer.

## Free route: SignPath Foundation (owner action required)

SignPath provides free code signing for open-source projects
(certificate issued to SignPath Foundation). Eligibility on paper:
OSI licence (GPL-3.0 ✓), actively maintained, already released in
the form to be signed (✓), documented functionality, own binaries
built verifiably from own source. Acceptance is discretionary and
reputation-based; new/small projects are often declined first time
and invited to reapply. Terms: https://signpath.org/terms.html

Steps only the owner (Θανάσης) can do/approve — **not submitted yet**:

1. Enable MFA on GitHub and SignPath (required for all team members).
2. Submit the SignPath Foundation application as repo owner with:
   repository, licence, description, download URL, artifacts to
   sign (origin-rust.exe + setup exe), reputation evidence
   (downloads, stars, community discussion).
3. After acceptance: create SignPath organization/project, link the
   GitHub Actions Trusted Build System, define artifact
   configuration + signing policy, add `SIGNPATH_API_TOKEN` secret
   and org/project/policy variables.
   Docs: https://docs.signpath.io/trusted-build-systems/github
4. Manually approve every release signing request (SignPath
   requirement — releases are never fully unattended).
5. Add the required attribution to the project/download pages:
   "Free code signing provided by SignPath.io, certificate by
   SignPath Foundation", with team roles and privacy statement.
   Do not add this text before acceptance.

Repo preparation already done: VERSIONINFO in the NSIS installer
(product name/version consistent), release workflow builds on
GitHub-hosted runners and uploads artifacts (the shape SignPath's
trusted build system expects), privacy doc in docs/PRIVACY.md.

## Paid fallbacks (not chosen, no spend approved)

- Certum Open Source Code Signing: ~€49/yr cloud, individuals,
  public non-commercial OSS project, ID verification.
- Azure Artifact Signing: $9.99/mo; individuals only US/Canada —
  a Greek individual is ineligible.
