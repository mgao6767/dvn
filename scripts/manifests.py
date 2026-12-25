"""Write what Homebrew and winget need for a release: a formula and a manifest that name the
archives of the release by their checksums.

    python scripts/manifests.py dist 0.4.0

The formula `rdv.rb` belongs in a tap, a repository named homebrew-rdv. The three files of
the manifest belong in a pull request to microsoft/winget-pkgs, below
manifests/m/mgao6767/rdv/VERSION."""
from pathlib import Path
import sys

REPOSITORY = "https://github.com/mgao6767/rdv"
SUMMARY = "Version control for large data files"
WINGET = "mgao6767.rdv"


def checksum(dist, target, kind):
    name = f"rdv-{target}.{kind}"
    text = (dist / f"{name}.sha256").read_text(encoding="ascii").split()
    if len(text) != 2 or text[1] != name or len(text[0]) != 64:
        raise SystemExit(f"{name}.sha256 does not name {name}")
    return text[0]


def formula(dist, version):
    def one(target):
        url = f"{REPOSITORY}/releases/download/v{version}/rdv-{target}.tar.gz"
        return f'url "{url}"\n      sha256 "{checksum(dist, target, "tar.gz")}"'
    return f'''class Rdv < Formula
  desc "{SUMMARY}"
  homepage "https://mgao6767.github.io/rdv/"
  version "{version}"
  license "MIT"

  on_macos do
    on_arm do
      {one("aarch64-apple-darwin")}
    end
    on_intel do
      {one("x86_64-apple-darwin")}
    end
  end

  on_linux do
    on_arm do
      {one("aarch64-unknown-linux-gnu")}
    end
    on_intel do
      {one("x86_64-unknown-linux-gnu")}
    end
  end

  def install
    bin.install "rdv"
  end

  test do
    assert_match version.to_s, shell_output("#{{bin}}/rdv --version")
  end
end
'''


def winget(dist, version):
    target = "x86_64-pc-windows-msvc"
    head = f"PackageIdentifier: {WINGET}\nPackageVersion: {version}\n"
    tail = "ManifestVersion: 1.6.0\n"
    return {
        f"{WINGET}.yaml": f"{head}DefaultLocale: en-US\nManifestType: version\n{tail}",
        f"{WINGET}.installer.yaml": f"""{head}InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: rdv-{version}-{target}\\rdv.exe
  PortableCommandAlias: rdv
Installers:
- Architecture: x64
  InstallerUrl: {REPOSITORY}/releases/download/v{version}/rdv-{target}.zip
  InstallerSha256: {checksum(dist, target, "zip").upper()}
ManifestType: installer
{tail}""",
        f"{WINGET}.locale.en-US.yaml": f"""{head}PackageLocale: en-US
Publisher: Adrian Gao
PublisherUrl: https://github.com/mgao6767
PackageName: rdv
PackageUrl: https://mgao6767.github.io/rdv/
License: MIT
LicenseUrl: {REPOSITORY}/blob/v{version}/LICENSE
ShortDescription: {SUMMARY}
Moniker: rdv
Tags:
- data
- version-control
- research
ReleaseNotesUrl: {REPOSITORY}/releases/tag/v{version}
ManifestType: defaultLocale
{tail}""",
    }


def main():
    dist, version = Path(sys.argv[1]), sys.argv[2]
    files = {"rdv.rb": formula(dist, version)} | winget(dist, version)
    for name, text in files.items():
        (dist / name).write_bytes(text.encode("utf-8"))
        print(dist / name)


if __name__ == "__main__":
    main()
