#!/bin/sh
# Installs the latest nfar into ~/.local/bin, or into $NFAR_BIN.
#   curl -fsSL https://raw.githubusercontent.com/mohamedxyz/neovim-far2l/HEAD/scripts/install.sh | sh
# NFAR_VERSION=v1.0.0 picks a version.
set -eu

main() {
    repo=https://github.com/mohamedxyz/neovim-far2l
    releases=${NFAR_RELEASES:-$repo/releases}
    bin=${NFAR_BIN:-$HOME/.local/bin}

    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) name=linux-x86_64 ;;
        Linux-aarch64 | Linux-arm64) name=linux-arm64 ;;
        Darwin-arm64) name=macos-apple-silicon ;;
        *) fail "there is no download for $(uname -s) $(uname -m); build from source, see $repo" ;;
    esac

    version=${NFAR_VERSION:-}
    if [ -z "$version" ]; then
        # The page of the latest release has its version at the end of its address.
        latest=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$releases/latest") ||
            fail "cannot reach $releases"
        version=${latest##*/}
    fi
    case $version in
        v[0-9]*) ;;
        *) fail "nothing has been released yet" ;;
    esac

    file=nfar-$version-$name.tar.gz
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' INT TERM
    echo "Downloading $file"
    curl -fsSL -o "$tmp/$file" "$releases/download/$version/$file" || fail "cannot download $file"
    curl -fsSL -o "$tmp/sums" "$releases/download/$version/SHA256SUMS" ||
        fail "cannot download the checksums"
    expected=$(awk -v file="$file" '$2 == file { print $1 }' "$tmp/sums")
    [ -n "$expected" ] || fail "there is no checksum for $file"
    if command -v sha256sum >/dev/null; then
        actual=$(sha256sum "$tmp/$file")
    else
        actual=$(shasum -a 256 "$tmp/$file")
    fi
    [ "${actual%% *}" = "$expected" ] || fail "the download is damaged: its checksum is wrong"

    tar xzf "$tmp/$file" -C "$tmp"
    mkdir -p "$bin"
    # A new file in its place, so that a running nfar is not disturbed.
    cp "$tmp/nfar-$version-$name/nfar" "$bin/.nfar.new"
    chmod 755 "$bin/.nfar.new"
    mv -f "$bin/.nfar.new" "$bin/nfar"
    echo "Installed $("$bin/nfar" --version) as $bin/nfar"

    case ":$PATH:" in
        *":$bin:"*) ;;
        *) echo "Add $bin to your PATH to run it as nfar." ;;
    esac
    command -v nvim >/dev/null || echo "You also need Neovim 0.9.5 or newer: https://neovim.io"
}

fail() {
    echo "nfar: $1" >&2
    exit 1
}

# All of it is read before any of it runs, should the download break off.
main
