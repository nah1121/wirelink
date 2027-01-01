# Signing and releasing

There are three separate kinds of signature:

| Signature | What it does | Needed? |
| --- | --- | --- |
| Updater key | Installed copies only accept updates signed with it | Yes. The release is not published without it |
| Android key | Android installs a new version over the old one only if both have the same signature | Yes, for the `.apk` |
| Code signing (Windows, Apple) | Tells the operating system who made the app, which reduces warnings | Optional in the workflow, advised |

Add all secrets in the GitHub repository under Settings > Secrets and variables > Actions, or in the `release` environment described below. Never put them in a file in the repository.

## How a release runs

1. Push a tag such as `v1.2.3`.
2. `prepare` checks that the tag matches the three version files, runs the type check, tests and licence check, and creates a draft release.
3. `build` builds Linux, Windows and both macOS versions and uploads them to the draft. Meanwhile, attach the signed Android app to the draft by hand, see [Android](#android).
4. `publish` stops if the Android app is missing. It writes `latest.json`, uploads it, downloads it again and checks that it covers Windows, both macOS types and Linux, and that every update was signed with the key the app trusts. Then it writes the release page with `tools/release_page.mjs` and publishes the release.

If a step fails, the release stays a draft and users keep getting the previous version. Fix the cause and use "Re-run failed jobs". If the code has to change, delete the draft and release a new version number.

### Approval before signing and publishing

The `build` and `publish` jobs use an environment called `release`. Without further setup it changes nothing. To add a manual check:

1. Open Settings > Environments > `release`.
2. Add yourself as a required reviewer, and limit deployment to tags that match `v*`.
3. Move the signing secrets from the repository into this environment.

You are then asked twice: before the build gets the secrets, and before the release goes public. Install and test the draft at the second point. GitHub does not offer required reviewers for private repositories on every plan.

## Updater key

| Secret | Content |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | The private key that belongs to `pubkey` in `src-tauri/tauri.conf.json` |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Its password |

**Keep this key and make an offline backup of it.** If it is lost or replaced, installed copies refuse every later update and users have to reinstall by hand. If it leaks, someone else can sign updates that your users' computers accept.

## Android

The workflow `android.yml` builds the app for 64-bit and 32-bit devices. It signs it if these two secrets exist. Without them it only checks that the app can be built.

| Secret | Content |
| --- | --- |
| `ANDROID_KEYSTORE` | The keystore file in base64. The name of the key in it is `wirelink` |
| `ANDROID_KEYSTORE_PASSWORD` | Its password, the same for the keystore and the key |

The release workflow does not use this key. Build the signed app from the same source, test it on a device, and attach it to the draft while the other builds run:

```bash
gh release upload v1.2.3 WireLink_1.2.3_android.apk
```

If `publish` ran before that, attach the file and use "Re-run failed jobs".

**Keep an offline backup of this key too.** Without it, people have to remove the app and install it again to get a new version, and lose their pairings.

## Windows

Choose one of the two options. If both are set, Azure is used. If only some of the secrets for an option are set, the build stops with an error.

### Option A: Azure Artifact Signing

The service was called Trusted Signing before. You need an Azure subscription, a finished identity validation, a signing account with a certificate profile, and an app registration that is allowed to sign with that profile (role "Artifact Signing Certificate Profile Signer"). Check the current role name, price and allowed countries in the [Microsoft documentation](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart).

| Secret | Content |
| --- | --- |
| `AZURE_TENANT_ID` | Directory (tenant) ID |
| `AZURE_CLIENT_ID` | Application (client) ID of the app registration |
| `AZURE_CLIENT_SECRET` | Client secret value. It expires, so note the date |
| `AZURE_SIGNING_ENDPOINT` | Endpoint for the account's region, for example `https://weu.codesigning.azure.net` |
| `AZURE_SIGNING_ACCOUNT` | Name of the signing account |
| `AZURE_SIGNING_PROFILE` | Name of the certificate profile |

The workflow signs with `artifact-signing-cli`, the tool named in the [Tauri documentation](https://v2.tauri.app/distribute/sign/windows/). It is a community tool, not a Microsoft product, and the workflow pins its version.

### Option B: certificate file

| Secret | Content |
| --- | --- |
| `WINDOWS_CERTIFICATE` | The `.pfx` file in base64 |
| `WINDOWS_CERTIFICATE_PASSWORD` | Password of the `.pfx` file |

The optional repository variable `WINDOWS_TIMESTAMP_URL` sets the timestamp server of your certificate issuer. The default is DigiCert's.

Certificates issued since June 2023 normally keep the private key on a hardware token or in a cloud service, so there is no `.pfx` to export. In that case use option A, or ask the issuer for a command line signing tool and add it as `signCommand`.

### What to expect

A valid signature shows your name instead of "Unknown publisher". SmartScreen can still warn about a new app until it has built up a reputation. According to Microsoft, an EV certificate no longer avoids this.

## macOS

You need a paid Apple Developer Program membership. Create a "Developer ID Application" certificate, export it with its private key as a `.p12` file, and create an app-specific password for your Apple account.

| Secret | Content |
| --- | --- |
| `APPLE_CERTIFICATE` | The `.p12` file in base64 |
| `APPLE_CERTIFICATE_PASSWORD` | Password of the `.p12` file |
| `APPLE_ID` | Apple account used for notarization |
| `APPLE_PASSWORD` | The app-specific password, not the account password |
| `APPLE_TEAM_ID` | Team ID from the developer account |

Without a certificate the app gets an ad hoc signature (`"signingIdentity": "-"` in `src-tauri/tauri.conf.json`). It costs nothing and does not remove any warning, but in our test a Mac could not connect to other computers with an unsigned app. **Remove that line when you add the secrets above**, so that the certificate is used.

Set all five or none. With all five set, Tauri signs the app and sends it to Apple for notarization, and the workflow checks the result.

To create the base64 text:

```bash
base64 -i certificate.p12 | tr -d '\n'                             # macOS
```

```powershell
[Convert]::ToBase64String([IO.File]::ReadAllBytes("certificate.pfx"))  # Windows
```

## Refuse unsigned releases

Once signing works, set the repository variable `REQUIRE_CODE_SIGNING` to `true`. The release then fails if the Windows or macOS secrets are missing.

## Pinned actions

Every action is pinned to a full commit SHA. To update one, read its release notes, get the SHA from its own repository, and change the SHA and the comment together:

```bash
git ls-remote https://github.com/actions/checkout "refs/tags/v6.1.0*"
```

If the output has a line ending in `^{}`, use that SHA.

`tauri-action` stays on v0.6.2 for now. Version 1 renames the macOS update files and changes the download links in the update manifest. Test an update from an installed copy before moving to it.

## Not yet tested

The signing steps were written from the Tauri documentation and source code. They have not run with real certificates. Test them with a test version, then check that an older installed copy updates to it.
