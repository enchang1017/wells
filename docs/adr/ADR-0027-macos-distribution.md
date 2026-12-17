# ADR-0027 macOS distribution and update policy

Accepted 2026-12-17. Extends ADR-0008 and ADR-0015 for F50 and issue #1.

Build Wells.app and the standalone CLI from one locked workspace revision on Apple Silicon. The workspace package version supplies bundle metadata and the expected tag. Package both executables together so the GUI prefers its sibling. Keep protocol negotiation independent of the application version. Never replace or restart a live daemon or terminate a session during installation.

Publish only on an explicit release action. Separate read-only build and test from publication. An ad-hoc signed preview must be visibly identified as unnotarized. Stable distribution requires Developer ID signing, hardened runtime, notarization and verification. Fail closed on missing credentials. Do not disable Gatekeeper or remove quarantine. Ship SHA-256 checksums for integrity. Keep credentials out of artifacts and command output.

Manual installation is the default and requires no background network request. Keep the prior app and CLI for rollback, preserve workspace state and preferences. Automatic checks and replacement require separate opt-in and verified publisher identity. Do not claim support for unattended updates until those controls have been tested.

## Release verification

Run `bash scripts/package-macos.sh` on an Apple Silicon Mac with the stable Rust toolchain. Run `bash scripts/test-macos-package.sh` to verify the archives in `dist/`. For a signed candidate set both `WELLS_SIGN_IDENTITY` (Developer ID Application identity) and `WELLS_NOTARY_PROFILE` (the name of an existing notarytool keychain profile). Only run this mode when authorized to submit the bundle to Apple. Keep credentials in Keychain. A missing half of the configuration is an error.

The macOS preview release workflow accepts the workspace version on main and outputs a downloadable artifact. Leave `publish_preview` disabled for verification. Enabling it publishes a prerelease for the tested commit after checking main CI and the artifact checksums. Each preview tag is single-use. A stable public release requires a separate decision after validating the notarized build on a clean Mac.
