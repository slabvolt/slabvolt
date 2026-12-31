<!--
Release notes template (#226). Paste this above GitHub's generated notes when
publishing a release, and replace VERSION with the tag.
-->

## Install

Linux and macOS:

```sh
curl -fsSL https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh
```

Or with wget: `wget -qO- https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh`. Windows: download `slabvolt-x86_64-pc-windows-msvc.zip` below and extract it. Manual steps for every platform are in the [install guide](https://github.com/slabvolt/slabvolt/blob/main/docs/src/guide/install.md).

## Unsigned builds

These binaries are not signed or notarized yet, so macOS Gatekeeper and Windows SmartScreen warn about an unidentified developer. Check your download against `SHA256SUMS` first.

- macOS: open the app once, then go to System Settings, Privacy & Security, and click Open Anyway. Or run `xattr -d com.apple.quarantine ~/Applications/Slabvolt.app`.
- Windows: in the SmartScreen dialog, click More info, then Run anyway.
