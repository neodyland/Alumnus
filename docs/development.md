# Development and releases

[Alumnus](../README.md) / Development and releases

## Build from source

Install Rust with [rustup](https://rustup.rs/). The toolchain version is pinned in [rust-toolchain.toml](../rust-toolchain.toml). Windows requires the Visual Studio C++ build tools and Windows SDK, macOS requires Xcode on macOS 15 or newer, and Linux requires a working X11 or Wayland graphics stack plus the apt build libraries listed in [ci.yml](../.github/workflows/ci.yml).

```sh
cargo run --locked -p alumnus-desktop
cargo test --locked --workspace
```

Both `alumnus` and `alumnus-server` accept `--version`.

## Development profile

The default `cargo run` build starts **Alumnus Dev** with a **DEV** badge.
Builds with debug assertions enabled use this profile automatically. Release builds
use the installed app's data by default. To test an optimized build in isolation,
set `ALUMNUS_PROFILE=dev` for that process. This PowerShell 7 command limits the
override to a child shell.

```powershell
pwsh -NoProfile -Command '$env:ALUMNUS_PROFILE="dev"; cargo run --locked --release -p alumnus-desktop'
```

The development profile uses its own `Alumnus-Dev` data root and a persistent device
UUID for SQLite, logs, and OS keychain entries. `ALUMNUS_DATA_DIR` overrides the root.
Even under a shared root, Dev uses `active-dev-profile` to select a directory under
`device-profiles/<uuid>`. It leaves the release database and `active-device-profile`
untouched. Existing data from earlier debug builds stays in its original location.

Dev only syncs with `https://localhost:8443` by default. To use another test server,
set `ALUMNUS_DEV_SYNC_SERVER` to its HTTPS base URL before launch. The port and base
path must match. Saved connections for other servers remain on disk and are skipped
at startup. Use a separate test server or account to avoid changing production data.

## Translations

The English catalog lives at [crates/alumnus-desktop/locales/en/messages.mf2](../crates/alumnus-desktop/locales/en/messages.mf2). Add a language by creating `crates/alumnus-desktop/locales/<locale>/messages.mf2` with a BCP 47 locale tag and matching `@locale` header while preserving message IDs and named arguments. The build validates and embeds all catalogs automatically, falling back to English for untranslated entries.

## Releases & Packaging

Continuous integration runs in [ci.yml](../.github/workflows/ci.yml) on branch pushes and pull requests. Tagged releases are handled separately by [release.yml](../.github/workflows/release.yml): bump the workspace version in [Cargo.toml](../Cargo.toml), push a matching tag such as `v0.1.0`, and GitHub Actions will build and verify all desktop packages, publish the multi-arch container image to GHCR, and create the GitHub Release with `SHA256SUMS`.

To publish an unsigned preview prerelease, set the Actions variable `ALUMNUS_UNSIGNED_PRERELEASE_TAG` to the exact prerelease tag (such as `v0.1.0-beta.1`) before pushing. Keep the Windows Installer `AppId` (`42B21C94-6DE4-4D2B-B7E5-9CC8A5E4A3E4`), macOS bundle ID (`app.alumnus.desktop`), and WebAuthn relying party (`alumnus.neody.land`) unchanged across releases. Every desktop package and server container ships a target-specific `THIRD-PARTY-LICENSES.txt` generated with `cargo-about 0.9.3` and [packaging/licenses.sh](../packaging/licenses.sh).

### Windows signing

Connect the repository to the [SignPath GitHub Actions integration](https://docs.signpath.io/trusted-build-systems/github) and create two ZIP artifact configurations signing the PE file at the archive root: `alumnus.exe` for the application and `alumnus-setup.exe` for the installer, both under a timestamped Authenticode production policy ([configuration examples](https://docs.signpath.io/artifact-configuration/examples)).

| GitHub Actions setting | Value |
| --- | --- |
| Secret `SIGNPATH_API_TOKEN` | Submitter API token authorized for the production policy |
| Variable `SIGNPATH_ORGANIZATION_ID` | SignPath organization ID |
| Variable `SIGNPATH_PROJECT_SLUG` | Alumnus project slug |
| Variable `SIGNPATH_SIGNING_POLICY_SLUG` | Production signing policy slug |
| Variable `SIGNPATH_APPLICATION_CONFIGURATION_SLUG` | Artifact configuration for `alumnus.exe` |
| Variable `SIGNPATH_INSTALLER_CONFIGURATION_SLUG` | Artifact configuration for `alumnus-setup.exe` |

### macOS signing and notarization

| macOS GitHub Actions secrets | Value |
| --- | --- |
| `MACOS_SIGNING_P12`, `MACOS_SIGNING_PASSWORD`, `MACOS_SIGNING_IDENTITY` | Base64-encoded Developer ID Application `.p12`, password, and signing identity |
| `MACOS_NOTARY_KEY`, `MACOS_NOTARY_KEY_ID`, `MACOS_NOTARY_ISSUER` | Base64-encoded App Store Connect `.p8` key, key ID, and issuer ID |

To package and notarize a macOS release locally on macOS 15+ with a Developer ID Application certificate and an `xcrun notarytool` profile ([Apple notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)):

```sh
rustup target add aarch64-apple-darwin
MACOSX_DEPLOYMENT_TARGET=15.0 cargo build --locked --release \
  --target aarch64-apple-darwin -p alumnus-desktop

ALUMNUS_MACOS_SIGNING_IDENTITY='Developer ID Application: Your Name (TEAMID)' \
ALUMNUS_MACOS_NOTARY_PROFILE=Alumnus \
  bash packaging/macos/bundle.sh 0.1.0 target/aarch64-apple-darwin/release/alumnus dist
```

See the [code signing policy](../README.md#code-signing-policy).
