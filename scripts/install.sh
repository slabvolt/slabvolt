#!/bin/sh
# Slabvolt installer for Linux (x64, arm64) and macOS (Intel, Apple silicon).
#
#   curl -fsSL https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh
#   wget -qO-  https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh
#
# Installs slabvolt-app (desktop) and slabvolt (CLI) into ~/.local/bin, plus a
# desktop entry on Linux or ~/Applications/Slabvolt.app on macOS.
# Options: --uninstall, --prefix DIR, --version TAG, --help.
#
# Environment:
#   SLABVOLT_VERSION        release tag to install (default: latest)
#   SLABVOLT_INSTALL_DIR    folder for the binaries (default: ~/.local/bin)
#   SLABVOLT_DOWNLOAD_BASE  release download root (default: the GitHub releases)
#   SLABVOLT_DOWNLOADER     curl or wget, to force one of them
set -eu

REPO_BASE="https://github.com/slabvolt/slabvolt/releases"
base="${SLABVOLT_DOWNLOAD_BASE:-$REPO_BASE}"
version="${SLABVOLT_VERSION:-latest}"
bin_dir="${SLABVOLT_INSTALL_DIR:-$HOME/.local/bin}"
action=install

usage() {
    cat <<'EOF'
Slabvolt installer (Linux x64/arm64, macOS Intel/Apple silicon)

Usage: install.sh [--uninstall] [--prefix DIR] [--version TAG]

  --uninstall     remove the installed binaries and launcher
  --prefix DIR    install the binaries into DIR instead of ~/.local/bin
  --version TAG   install a specific release tag instead of the latest
  --help          show this help
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --uninstall) action=uninstall ;;
        --prefix)
            [ $# -ge 2 ] || { echo "install.sh: --prefix needs a folder" >&2; exit 2; }
            bin_dir=$2; shift ;;
        --prefix=*) bin_dir=${1#--prefix=} ;;
        --version)
            [ $# -ge 2 ] || { echo "install.sh: --version needs a tag" >&2; exit 2; }
            version=$2; shift ;;
        --version=*) version=${1#--version=} ;;
        --help|-h) usage; exit 0 ;;
        *) echo "install.sh: unknown option $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }

os=$(uname -s)
case "$os" in
    Linux) platform=linux ;;
    Darwin) platform=macos ;;
    *) die "unsupported operating system: $os (Linux and macOS are supported; on Windows, download the .zip from the releases page)" ;;
esac

desktop_file="${XDG_DATA_HOME:-$HOME/.local/share}/applications/slabvolt.desktop"
icon_dir="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps"
app_bundle="$HOME/Applications/Slabvolt.app"

if [ "$action" = uninstall ]; then
    rm -f "$bin_dir/slabvolt-app" "$bin_dir/slabvolt" "$icon_dir/slabvolt.png"
    if [ "$platform" = linux ]; then
        rm -f "$desktop_file"
    else
        rm -rf "$app_bundle"
    fi
    say "Slabvolt removed from $bin_dir."
    exit 0
fi

arch=$(uname -m)
case "$platform-$arch" in
    linux-x86_64|linux-amd64) target=x86_64-unknown-linux-gnu ;;
    linux-aarch64|linux-arm64) target=aarch64-unknown-linux-gnu ;;
    macos-x86_64) target=x86_64-apple-darwin ;;
    macos-arm64|macos-aarch64) target=aarch64-apple-darwin ;;
    *) die "unsupported architecture: $arch on $os (x64 and arm64 are supported)" ;;
esac

downloader="${SLABVOLT_DOWNLOADER:-}"
if [ -z "$downloader" ]; then
    if command -v curl >/dev/null 2>&1; then
        downloader=curl
    elif command -v wget >/dev/null 2>&1; then
        downloader=wget
    else
        die "curl or wget is required"
    fi
fi

fetch() {
    case "$downloader" in
        curl) curl -fsSL "$1" -o "$2" ;;
        wget) wget -q -O "$2" "$1" ;;
        *) die "unknown downloader: $downloader" ;;
    esac
}

if [ "$version" = latest ]; then
    url_dir="$base/latest/download"
else
    url_dir="$base/download/$version"
fi
asset="slabvolt-$target.tar.gz"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

say "Downloading $asset ($version) for $platform $arch..."
fetch "$url_dir/$asset" "$tmp/$asset" || die "could not download $url_dir/$asset"

# Check the archive against the release's SHA256SUMS when it is published.
if fetch "$url_dir/SHA256SUMS" "$tmp/SHA256SUMS" 2>/dev/null; then
    expected=$(awk -v f="$asset" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS" | head -n 1)
    if [ -n "$expected" ]; then
        if command -v sha256sum >/dev/null 2>&1; then
            actual=$(sha256sum "$tmp/$asset" | awk '{ print $1 }')
        elif command -v shasum >/dev/null 2>&1; then
            actual=$(shasum -a 256 "$tmp/$asset" | awk '{ print $1 }')
        else
            actual=""
            say "No sha256sum or shasum found; skipping the checksum check."
        fi
        if [ -n "$actual" ] && [ "$actual" != "$expected" ]; then
            die "checksum mismatch for $asset (expected $expected, got $actual)"
        fi
    fi
fi

tar -xzf "$tmp/$asset" -C "$tmp" || die "could not unpack $asset"
src="$tmp/slabvolt-$target"
[ -f "$src/slabvolt-app" ] || src="$tmp"
[ -f "$src/slabvolt-app" ] || die "$asset does not contain slabvolt-app"

mkdir -p "$bin_dir"
for exe in slabvolt-app slabvolt; do
    if [ -f "$src/$exe" ]; then
        cp "$src/$exe" "$bin_dir/$exe.new"
        chmod 755 "$bin_dir/$exe.new"
        mv -f "$bin_dir/$exe.new" "$bin_dir/$exe"
    fi
done

if [ -f "$src/slabvolt.png" ]; then
    mkdir -p "$icon_dir"
    cp "$src/slabvolt.png" "$icon_dir/slabvolt.png"
    icon="$icon_dir/slabvolt.png"
else
    icon=slabvolt
fi

if [ "$platform" = linux ]; then
    mkdir -p "$(dirname "$desktop_file")"
    cat > "$desktop_file" <<EOF
[Desktop Entry]
Type=Application
Name=Slabvolt
Comment=ESP32 circuit simulator
Exec="$bin_dir/slabvolt-app"
Icon=$icon
Terminal=false
Categories=Development;Electronics;
EOF
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$(dirname "$desktop_file")" >/dev/null 2>&1 || true
    fi
    say "Desktop entry: $desktop_file"
else
    rm -rf "$app_bundle"
    mkdir -p "$app_bundle/Contents/MacOS" "$app_bundle/Contents/Resources"
    cp "$bin_dir/slabvolt-app" "$app_bundle/Contents/MacOS/slabvolt-app"
    if [ -f "$src/slabvolt.icns" ]; then
        cp "$src/slabvolt.icns" "$app_bundle/Contents/Resources/slabvolt.icns"
        icon_key='  <key>CFBundleIconFile</key><string>slabvolt</string>'
    else
        icon_key=''
    fi
    cat > "$app_bundle/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Slabvolt</string>
  <key>CFBundleDisplayName</key><string>Slabvolt</string>
  <key>CFBundleIdentifier</key><string>com.slabvolt.app</string>
  <key>CFBundleExecutable</key><string>slabvolt-app</string>
  <key>CFBundlePackageType</key><string>APPL</string>
$icon_key
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
    say "Application: $app_bundle"
fi

say "Installed slabvolt-app and slabvolt in $bin_dir."
case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *) say "Add $bin_dir to PATH to run slabvolt from a terminal, for example: export PATH=\"$bin_dir:\$PATH\"" ;;
esac
say "To remove Slabvolt later, run this installer again with --uninstall."
