#!/bin/sh
# Offline tests for scripts/install.sh (#226).
#
# Builds fake release archives for every supported OS/arch pair, serves them
# from a local HTTP server, and runs the installer with curl and with wget
# against a temporary HOME. Nothing is downloaded from the internet.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
installer="$here/install.sh"
work=$(mktemp -d)
server_pid=""
cleanup() {
    [ -n "$server_pid" ] && kill "$server_pid" 2>/dev/null
    rm -rf "$work"
}
trap cleanup EXIT

fails=0
pass() { echo "ok   - $1"; }
fail() { echo "FAIL - $1"; fails=$((fails + 1)); }
check() { if eval "$2"; then pass "$1"; else fail "$1"; fi; }

# Fake uname so one host can exercise every OS/arch pair.
mkdir -p "$work/fakebin"
cat > "$work/fakebin/uname" <<'EOF'
#!/bin/sh
case "$1" in
    -s) echo "$FAKE_OS" ;;
    -m) echo "$FAKE_ARCH" ;;
    *) echo "$FAKE_OS" ;;
esac
EOF
chmod +x "$work/fakebin/uname"

# Release tree: v9.9.9/<asset>.tar.gz for each target, plus SHA256SUMS.
rel="$work/serve/v9.9.9"
mkdir -p "$rel"
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-apple-darwin aarch64-apple-darwin; do
    stage="$work/stage/slabvolt-$target"
    mkdir -p "$stage"
    printf '#!/bin/sh\necho slabvolt-app %s\n' "$target" > "$stage/slabvolt-app"
    printf '#!/bin/sh\necho slabvolt %s\n' "$target" > "$stage/slabvolt"
    chmod +x "$stage/slabvolt-app" "$stage/slabvolt"
    cp "$here/../assets/brand/png/slabvolt-icon-256.png" "$stage/slabvolt.png"
    tar -czf "$rel/slabvolt-$target.tar.gz" -C "$work/stage" "slabvolt-$target"
done
(cd "$rel" && if command -v sha256sum >/dev/null 2>&1; then sha256sum ./*.tar.gz; else shasum -a 256 ./*.tar.gz; fi | sed 's|\./||' > SHA256SUMS)
mkdir -p "$work/serve/latest" "$work/serve/download" && ln -s ../v9.9.9 "$work/serve/download/v9.9.9" && ln -s ../v9.9.9 "$work/serve/latest/download"

port=$((20000 + $$ % 20000))
(cd "$work/serve" && python3 -m http.server "$port" --bind 127.0.0.1 >/dev/null 2>&1) &
server_pid=$!
i=0
until curl -fsS "http://127.0.0.1:$port/latest/download/SHA256SUMS" >/dev/null 2>&1; do
    i=$((i + 1))
    [ "$i" -gt 50 ] && { echo "local server did not start"; exit 1; }
    sleep 0.1
done
base="http://127.0.0.1:$port"

# run_install HOME_DIR DOWNLOADER OS ARCH [args...]
run_install() {
    h=$1; dl=$2; os=$3; arch=$4; shift 4
    dl_dir=$(dirname "$(command -v "$dl")")
    env -i PATH="$work/fakebin:$dl_dir:/usr/bin:/bin" HOME="$h" FAKE_OS="$os" FAKE_ARCH="$arch" \
        SLABVOLT_DOWNLOAD_BASE="$base" SLABVOLT_DOWNLOADER="$dl" SLABVOLT_VERSION=latest \
        sh "$installer" "$@" > "$h.log" 2>&1
}

for dl in curl wget; do
    if ! command -v "$dl" >/dev/null 2>&1; then
        echo "skip - $dl not installed"
        continue
    fi
    for combo in "Linux x86_64 x86_64-unknown-linux-gnu" "Linux aarch64 aarch64-unknown-linux-gnu" \
                 "Darwin x86_64 x86_64-apple-darwin" "Darwin arm64 aarch64-apple-darwin"; do
        set -- $combo
        os=$1; arch=$2; target=$3
        h="$work/home-$dl-$target"
        mkdir -p "$h"
        name="$dl $os $arch"
        if run_install "$h" "$dl" "$os" "$arch"; then pass "$name installs"; else fail "$name installs"; cat "$h.log"; fi
        check "$name puts slabvolt-app in ~/.local/bin" "[ -x '$h/.local/bin/slabvolt-app' ]"
        check "$name installs the matching build" "'$h/.local/bin/slabvolt-app' | grep -q '$target'"
        check "$name puts the slabvolt CLI in ~/.local/bin" "[ -x '$h/.local/bin/slabvolt' ]"
        if [ "$os" = Linux ]; then
            d="$h/.local/share/applications/slabvolt.desktop"
            check "$name writes a desktop entry" "[ -f '$d' ]"
            check "$name desktop entry runs the installed app" "grep -qF 'Exec=\"$h/.local/bin/slabvolt-app\"' '$d'"
        else
            check "$name creates ~/Applications/Slabvolt.app" "[ -x '$h/Applications/Slabvolt.app/Contents/MacOS/slabvolt-app' ]"
            check "$name app bundle has an Info.plist" "[ -f '$h/Applications/Slabvolt.app/Contents/Info.plist' ]"
        fi
        # Reinstall over an existing install works.
        if run_install "$h" "$dl" "$os" "$arch"; then pass "$name reinstalls"; else fail "$name reinstalls"; cat "$h.log"; fi
        if run_install "$h" "$dl" "$os" "$arch" --uninstall; then pass "$name uninstalls"; else fail "$name uninstalls"; cat "$h.log"; fi
        check "$name uninstall removes the binaries" "[ ! -e '$h/.local/bin/slabvolt-app' ] && [ ! -e '$h/.local/bin/slabvolt' ]"
        check "$name uninstall removes the launcher" "[ ! -e '$h/.local/share/applications/slabvolt.desktop' ] && [ ! -e '$h/Applications/Slabvolt.app' ]"
    done
done

# Unsupported platform fails clearly and installs nothing.
h="$work/home-unsupported"; mkdir -p "$h"
if run_install "$h" curl FreeBSD x86_64; then fail "unsupported OS exits non-zero"; else pass "unsupported OS exits non-zero"; fi
check "unsupported OS explains why" "grep -qi 'unsupported' '$h.log'"
check "unsupported OS installs nothing" "[ ! -e '$h/.local/bin/slabvolt-app' ]"

h="$work/home-arch"; mkdir -p "$h"
if run_install "$h" curl Linux riscv64; then fail "unsupported arch exits non-zero"; else pass "unsupported arch exits non-zero"; fi

# A corrupt download is rejected by the checksum.
h="$work/home-corrupt"; mkdir -p "$h"
cp "$rel/slabvolt-x86_64-unknown-linux-gnu.tar.gz" "$work/good.tgz"
echo tampered >> "$rel/slabvolt-x86_64-unknown-linux-gnu.tar.gz"
if run_install "$h" curl Linux x86_64; then fail "checksum mismatch exits non-zero"; else pass "checksum mismatch exits non-zero"; fi
check "checksum mismatch installs nothing" "[ ! -e '$h/.local/bin/slabvolt-app' ]"
cp "$work/good.tgz" "$rel/slabvolt-x86_64-unknown-linux-gnu.tar.gz"

# Missing version fails cleanly.
h="$work/home-missing"; mkdir -p "$h"
if env -i PATH="$work/fakebin:/usr/bin:/bin" HOME="$h" FAKE_OS=Linux FAKE_ARCH=x86_64 \
    SLABVOLT_DOWNLOAD_BASE="$base" SLABVOLT_VERSION=v0.0.0-none sh "$installer" >"$h.log" 2>&1; then
    fail "missing release exits non-zero"
else
    pass "missing release exits non-zero"
fi

# Custom prefix.
h="$work/home-prefix"; mkdir -p "$h"
if run_install "$h" curl Linux x86_64 --prefix "$h/opt/bin"; then pass "--prefix installs"; else fail "--prefix installs"; cat "$h.log"; fi
check "--prefix puts the app in the chosen folder" "[ -x '$h/opt/bin/slabvolt-app' ]"

# A pinned version uses <base>/download/<tag>/.
h="$work/home-pinned"; mkdir -p "$h"
if env -i PATH="$work/fakebin:/usr/bin:/bin" HOME="$h" FAKE_OS=Linux FAKE_ARCH=x86_64 \
    SLABVOLT_DOWNLOAD_BASE="$base" sh "$installer" --version v9.9.9 >"$h.log" 2>&1; then pass "--version v9.9.9 installs"; else fail "--version v9.9.9 installs"; cat "$h.log"; fi
check "--version puts the app in ~/.local/bin" "[ -x '$h/.local/bin/slabvolt-app' ]"

# Piped form, as in the documented one-liner (the served copy is the script itself).
cp "$installer" "$work/serve/latest/download/install.sh"
h="$work/home-piped"; mkdir -p "$h"
if curl -fsSL "$base/latest/download/install.sh" | env -i PATH="$work/fakebin:/usr/bin:/bin" HOME="$h" FAKE_OS=Darwin FAKE_ARCH=arm64 SLABVOLT_DOWNLOAD_BASE="$base" sh >"$h.log" 2>&1; then pass "curl | sh installs"; else fail "curl | sh installs"; cat "$h.log"; fi
check "curl | sh creates the macOS app bundle" "[ -x '$h/Applications/Slabvolt.app/Contents/MacOS/slabvolt-app' ]"
h="$work/home-piped-wget"; mkdir -p "$h"
if wget -qO- "$base/latest/download/install.sh" | env -i PATH="$work/fakebin:/usr/bin:/bin" HOME="$h" FAKE_OS=Linux FAKE_ARCH=aarch64 SLABVOLT_DOWNLOAD_BASE="$base" sh >"$h.log" 2>&1; then pass "wget -qO- | sh installs"; else fail "wget -qO- | sh installs"; cat "$h.log"; fi
check "wget -qO- | sh writes the Linux desktop entry" "[ -f '$h/.local/share/applications/slabvolt.desktop' ]"

# The script itself is POSIX sh.
if sh -n "$installer"; then pass "install.sh parses with sh -n"; else fail "install.sh parses with sh -n"; fi
if command -v dash >/dev/null 2>&1; then
    if dash -n "$installer"; then pass "install.sh parses with dash -n"; else fail "install.sh parses with dash -n"; fi
fi

echo
if [ "$fails" -eq 0 ]; then echo "all installer tests passed"; else echo "$fails installer test(s) failed"; exit 1; fi
