# Install Slabvolt™

There are no tagged releases yet. The commands on this page work from the first release onwards; until then, build from source as described in the [README](https://github.com/slabvolt/slabvolt#quickstart).

## One-line installer (Linux and macOS)

On Linux (x64 or arm64) and macOS (Intel or Apple silicon), this installs the desktop app `slabvolt-app` and the command-line tool `slabvolt` into `~/.local/bin`:

```sh
curl -fsSL https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh
```

If you have `wget` instead of `curl`:

```sh
wget -qO- https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh
```

On Linux the installer adds a Slabvolt entry to the application menu. On macOS it creates `~/Applications/Slabvolt.app`. It checks the download against the release's `SHA256SUMS` file. If `~/.local/bin` is not on your `PATH`, the installer prints the line to add.

To install a specific release, pass its tag:

```sh
curl -fsSL https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh -s -- --version v0.3.0
```

To pick a different folder for the binaries, pass `--prefix DIR`.

If you prefer to read a script before running it, download `install.sh` from the release page, read it, and run `sh install.sh`.

## Uninstall

```sh
curl -fsSL https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh -s -- --uninstall
```

This removes the two binaries, the icon, and the Linux desktop entry or the macOS app bundle. Your saved preferences stay in the Slabvolt configuration folder.

## Manual install from an archive

Each release has these archives:

| Platform | Archive |
|---|---|
| Linux x64 | `slabvolt-x86_64-unknown-linux-gnu.tar.gz` |
| Linux arm64 | `slabvolt-aarch64-unknown-linux-gnu.tar.gz` |
| macOS Intel | `slabvolt-x86_64-apple-darwin.tar.gz` |
| macOS Apple silicon | `slabvolt-aarch64-apple-darwin.tar.gz` |
| Windows x64 | `slabvolt-x86_64-pc-windows-msvc.zip` |

Download the archive for your machine and `SHA256SUMS` from the [releases page](https://github.com/slabvolt/slabvolt/releases). On Linux and macOS, check and unpack it like this:

```sh
sha256sum --check --ignore-missing SHA256SUMS   # macOS: shasum -a 256 --check
tar -xzf slabvolt-x86_64-unknown-linux-gnu.tar.gz
./slabvolt-x86_64-unknown-linux-gnu/slabvolt-app
```

On Windows, check the zip with `Get-FileHash .\slabvolt-x86_64-pc-windows-msvc.zip`, extract it, and run `slabvolt-app.exe`.

## Unsigned builds: macOS Gatekeeper and Windows SmartScreen

The release binaries are not signed or notarized yet. macOS and Windows warn about apps from an unidentified developer. The warnings mean the operating system cannot confirm who published the app. Check the SHA-256 of your download against `SHA256SUMS` first, then use one of the steps below.

### macOS

The installer downloads with `curl` or `wget`, which do not add the quarantine flag, so an installed copy usually opens without a prompt. A copy downloaded in a browser does get the flag.

1. Try to open Slabvolt once. macOS says it cannot verify the developer.
2. Open System Settings, go to Privacy & Security, and scroll down to the Security section.
3. Click Open Anyway next to the Slabvolt message and confirm with Open Anyway.

On older macOS versions you can also Control-click the app and choose Open.

From a terminal, this removes the quarantine flag from the app instead:

```sh
xattr -d com.apple.quarantine ~/Applications/Slabvolt.app
```

If macOS says the app "is damaged and can't be opened", the download is quarantined and unsigned. The same `xattr` command clears that message.

### Windows

1. When SmartScreen shows "Windows protected your PC", click More info.
2. Check that the app name is `slabvolt-app.exe`, then click Run anyway.

If the zip itself was marked as downloaded from the internet, right-click the zip, open Properties, tick Unblock, and extract it again.

These steps will change once the macOS builds are notarized and the Windows builds carry an Authenticode signature.

## First run

The first time the desktop app opens, it shows a short welcome prompt with three steps: Welcome, Pick or open a starter circuit, and Start running. Start the LED blink demo starts that circuit in one click. Skip, Esc, or the close button closes the prompt, and it does not show again on later starts. The prompt sits over the app without blocking it, so the circuit underneath keeps running.
