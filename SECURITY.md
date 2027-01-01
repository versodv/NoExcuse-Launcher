# Security Policy

## Supported Versions

Only the latest stable release of **NoExcuse Launcher** receives security updates.

| Version | Supported |
| ------- | --------- |
| `2.3.x` (Latest) | Yes |
| `< 2.3.0` | No |

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues or discussions.

Instead, report them privately using GitHub's **Private Vulnerability Reporting**:

- [Report a vulnerability](https://github.com/versodv/noexcuse-launcher/security/advisories/new)

When submitting a report, please include:

- Affected NoExcuse Launcher version and OS (Windows 10/11 or Linux)
- Clear reproduction steps or a minimal proof of concept
- Expected impact (for example: arbitrary file write, path traversal, privilege escalation, or update verification bypass)

As a solo developer, I aim to acknowledge reports within a few days, validate the issue, and coordinate a fix before public disclosure.

## Scope

### In Scope
- `NoExcuse-Launcher` desktop application (`launcher-rs/`)
- Self-updater, release download flow, and SHA-256 verification
- Archive extraction (`.zip` / `.7z`) and game file install/backup/uninstall logic
- Windows MSI installer (`installer/`) and Linux AppImage packaging
- GitHub Actions release workflows

### Out of Scope
- **Antivirus false positives** on unsigned binaries: verify the file against `SHA256SUMS.txt` and GitHub Build Attestations on the official [Releases](https://github.com/versodv/noexcuse-launcher/releases) page, or open a normal issue.
- **Anti-Cheat bans or detections:** the built-in Anti-Cheat Warning Guard is best-effort only. NoExcuse mods are strictly for single-player games.
- **Third-party or sibling projects:** report issues in [NoExcuse-FG](https://github.com/versodv/noexcuse-fg), [NoExcuse-SR](https://github.com/versodv/noexcuse-sr), or upstream OptiScaler to their respective repositories.

## Verifying Official Releases

Official releases are published exclusively on [GitHub Releases](https://github.com/versodv/noexcuse-launcher/releases) with `SHA256SUMS.txt` checksums and GitHub Artifact Attestations.
