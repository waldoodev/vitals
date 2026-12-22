#!/bin/sh
# Installs Vitals on macOS and Linux: takes the program for this computer
# from the project's releases, checks it against the published checksum and
# puts it into ~/.local/bin. Run it again later and it puts the newest
# version over the old one, also while Vitals is open.
#
#   curl -fsSL https://raw.githubusercontent.com/waldoodev/vitals/main/install.sh | sh
#
# What can be set (all optional):
#   VITALS_VERSION   the version to install, like v0.1.0 (default: the latest)
#   VITALS_BIN       the folder for the program (default: ~/.local/bin)
#   VITALS_SETUP     1 also gives your AI agents the Vitals skills (vitals setup)
#   VITALS_TARGET    the download to take, when the guess for this computer
#                    is wrong, like x86_64-unknown-linux-musl
#   VITALS_FROM      a folder or a web address that already holds the
#                    download and SHA256SUMS.txt (a copy you made, a mirror)
#   VITALS_REPO      another copy of the project on GitHub, as owner/name
set -eu

REPO="${VITALS_REPO:-waldoodev/vitals}"
BIN="${VITALS_BIN:-$HOME/.local/bin}"

say() { printf '%s\n' "$*"; }
fail() {
    printf 'vitals install: %s\n' "$*" >&2
    exit 1
}

fetch() {
    if command -v curl > /dev/null 2>&1; then
        curl -fsSL "$1" -o "$2" || fail "cannot download $1"
    elif command -v wget > /dev/null 2>&1; then
        wget -qO "$2" "$1" || fail "cannot download $1"
    else
        fail "curl or wget is needed for the download"
    fi
}

# Which download fits this computer.
target="${VITALS_TARGET:-}"
if [ -z "$target" ]; then
    os="$(uname -s)"
    arch="$(uname -m)"
    case "$os $arch" in
        "Darwin arm64") target=aarch64-apple-darwin ;;
        "Darwin x86_64") target=x86_64-apple-darwin ;;
        "Linux x86_64" | "Linux amd64") target=x86_64-unknown-linux-musl ;;
        "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-musl ;;
        MINGW* | MSYS* | CYGWIN*)
            fail "this is Windows. In PowerShell run:  irm https://raw.githubusercontent.com/$REPO/main/install.ps1 | iex"
            ;;
        *)
            fail "there is no download for $os $arch yet. With Rust installed you can build it: cargo install --git https://github.com/$REPO --locked"
            ;;
    esac
fi
name="vitals-$target"

tmp="$(mktemp -d)"
stage=""
trap 'rm -rf "$tmp"; if [ -n "$stage" ]; then rm -f "$stage"; fi' EXIT

from="${VITALS_FROM:-}"
case "$from" in
    http://* | https://* | "")
        if [ -z "$from" ]; then
            # No question to GitHub's API (it turns shared addresses away
            # after a few dozen an hour): the newest release has an address
            # of its own.
            if [ -n "${VITALS_VERSION:-}" ]; then
                from="https://github.com/$REPO/releases/download/$VITALS_VERSION"
            else
                from="https://github.com/$REPO/releases/latest/download"
            fi
        fi
        from="${from%/}"
        say "Downloading Vitals ($target)..."
        fetch "$from/$name.tar.gz" "$tmp/$name.tar.gz"
        fetch "$from/SHA256SUMS.txt" "$tmp/SHA256SUMS.txt"
        ;;
    *)
        for file in "$name.tar.gz" SHA256SUMS.txt; do
            [ -f "$from/$file" ] || fail "there is no $file in $from"
            cp "$from/$file" "$tmp/"
        done
        ;;
esac

# The download must be the very file the project published.
want="$(awk -v file="$name.tar.gz" '{ f = $2; sub(/^\*/, "", f); if (f == file) print $1 }' "$tmp/SHA256SUMS.txt")"
[ -n "$want" ] || fail "SHA256SUMS.txt does not list $name.tar.gz"
if command -v sha256sum > /dev/null 2>&1; then
    have="$(sha256sum "$tmp/$name.tar.gz" | cut -d ' ' -f 1)"
elif command -v shasum > /dev/null 2>&1; then
    have="$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d ' ' -f 1)"
else
    fail "sha256sum or shasum is needed to check the download"
fi
[ "$want" = "$have" ] || fail "the download does not match its checksum. Nothing was installed"

tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
[ -f "$tmp/$name/vitals" ] || fail "the download has no program in it"

# Next to where it goes (the temporary folder may not allow programs to run).
mkdir -p "$BIN"
stage="$(mktemp "$BIN/.vitals.XXXXXXXX")"
cp "$tmp/$name/vitals" "$stage"
chmod +x "$stage"
# It must start on this computer before it replaces anything.
version="$("$stage" --version 2> /dev/null)" || version=""
if [ -z "$version" ]; then
    fail "the downloaded program does not start on this computer. Nothing was installed"
fi
# Into place in one step, so a copy that is running is never half replaced.
mv -f "$stage" "$BIN/vitals"
stage=""

say "Vitals is installed ($version): $BIN/vitals"
if [ "${VITALS_SETUP:-}" = 1 ]; then
    "$BIN/vitals" setup
else
    # Skills from an earlier setup are brought up to date. An old version,
    # asked for by its number, cannot do that: then they stay as they are.
    "$BIN/vitals" setup --refresh 2> /dev/null || true
fi
case ":$PATH:" in
    *":$BIN:"*) ;;
    *)
        say ""
        say "You can run \"$BIN/vitals\" demo right away."
        say "To use vitals from any folder, add this line to your shell profile:"
        say ""
        say "  export PATH=\"$BIN:\$PATH\""
        ;;
esac
say ""
say "Run  vitals demo  to try the controls, or  vitals  to see your jobs."
if [ "${VITALS_SETUP:-}" != 1 ]; then
    say "Type  vitals setup  to give your AI agents the Vitals skills."
fi
