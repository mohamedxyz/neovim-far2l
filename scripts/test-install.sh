#!/bin/sh
# Runs install.sh and packages.py against a made-up release.
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

files=$tmp/releases/download/v1.2.3
mkdir -p "$files"
for name in linux-x86_64 linux-arm64 macos-apple-silicon; do
    dir=nfar-v1.2.3-$name
    mkdir "$tmp/$dir"
    printf '#!/bin/sh\necho nfar 1.2.3\n' > "$tmp/$dir/nfar"
    tar czf "$files/$dir.tar.gz" -C "$tmp" "$dir"
done
echo zip > "$files/nfar-v1.2.3-windows-x86_64.zip"
(cd "$files" && sha256sum nfar-*) > "$tmp/sums"
cp "$tmp/sums" "$files/SHA256SUMS"

export HOME="$tmp/home" NFAR_VERSION=v1.2.3 NFAR_RELEASES="file://$tmp/releases"
sh install.sh
[ "$("$HOME/.local/bin/nfar")" = "nfar 1.2.3" ]

# A wrong checksum installs nothing.
rm "$HOME/.local/bin/nfar"
sed 's/^......../00000000/' "$tmp/sums" > "$files/SHA256SUMS"
if sh install.sh; then
    echo "a damaged download was installed" >&2
    exit 1
fi
[ ! -e "$HOME/.local/bin/nfar" ]

python3 packages.py v1.2.3 "$tmp/sums" "$tmp/packages"
bash -n "$tmp/packages/PKGBUILD"
python3 -m json.tool "$tmp/packages/nfar.json" > /dev/null
ruby -c "$tmp/packages/nfar.rb"
if grep -r None "$tmp/packages"; then
    echo "a download is missing in the package files" >&2
    exit 1
fi
echo "All good."
