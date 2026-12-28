"""Write the files that package managers need for a release.

Usage: packages.py VERSION SHA256SUMS OUTPUT_FOLDER
"""

import json
import pathlib
import sys

REPO = "https://github.com/mohamedxyz/neovim-far2l"
ABOUT = "Two-panel file manager in the style of far2l, with Neovim inside"

version, sums, out = sys.argv[1].removeprefix("v"), sys.argv[2], pathlib.Path(sys.argv[3])
hashes = {}
for line in pathlib.Path(sums).read_text().splitlines():
    digest, name = line.split()
    hashes[name.lstrip("*")] = digest


def download(name):
    file = f"nfar-v{version}-{name}"
    return f"{REPO}/releases/download/v{version}/{file}", hashes.get(file)


def homebrew():
    def source(name):
        url, digest = download(f"{name}.tar.gz")
        return f'url "{url}"\n      sha256 "{digest}"' if digest else None

    blocks = []
    for system, builds in (
        ("macos", [("arm", "macos-apple-silicon")]),
        ("linux", [("intel", "linux-x86_64"), ("arm", "linux-arm64")]),
    ):
        inner = [
            f"    on_{chip} do\n      {source(name)}\n    end"
            for chip, name in builds
            if source(name)
        ]
        if inner:
            blocks.append(f"  on_{system} do\n" + "\n".join(inner) + "\n  end\n")
    return f"""class Nfar < Formula
  desc "{ABOUT}"
  homepage "{REPO}"
  version "{version}"
  license "MIT"

  depends_on "neovim"

{chr(10).join(blocks)}
  def install
    bin.install "nfar"
    doc.install "README.md", "THIRD-PARTY.txt"
  end

  test do
    assert_match version.to_s, shell_output("#{{bin}}/nfar --version")
  end
end
"""


def scoop():
    url, digest = download("windows-x86_64.zip")
    manifest = {
        "version": version,
        "description": ABOUT,
        "homepage": REPO,
        "license": "MIT",
        "suggest": {"neovim": "main/neovim"},
        "architecture": {"64bit": {"url": url, "hash": digest}},
        "extract_dir": f"nfar-v{version}-windows-x86_64",
        "bin": "nfar.exe",
        "checkver": "github",
        "autoupdate": {
            "architecture": {
                "64bit": {
                    "url": f"{REPO}/releases/download/v$version/nfar-v$version-windows-x86_64.zip"
                }
            },
            "hash": {"url": "$baseurl/SHA256SUMS"},
            "extract_dir": "nfar-v$version-windows-x86_64",
        },
    }
    return json.dumps(manifest, indent=4) + "\n"


def arch():
    intel, intel_hash = download("linux-x86_64.tar.gz")
    arm, arm_hash = download("linux-arm64.tar.gz")
    return f"""pkgname=nfar-bin
pkgver={version}
pkgrel=1
pkgdesc="{ABOUT}"
arch=(x86_64 aarch64)
url="{REPO}"
license=(MIT)
depends=(neovim)
provides=(nfar)
conflicts=(nfar)
source_x86_64=("{intel}")
source_aarch64=("{arm}")
sha256sums_x86_64=("{intel_hash}")
sha256sums_aarch64=("{arm_hash}")

package() {{
    cd nfar-v{version}-linux-*
    install -Dm755 nfar "$pkgdir/usr/bin/nfar"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
    install -Dm644 README.md THIRD-PARTY.txt -t "$pkgdir/usr/share/doc/$pkgname"
}}
"""


out.mkdir(parents=True, exist_ok=True)
for name, text in (("nfar.rb", homebrew()), ("nfar.json", scoop()), ("PKGBUILD", arch())):
    (out / name).write_text(text, newline="\n")
