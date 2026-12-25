"""Write what Homebrew and winget need for a release: a formula and a manifest that name the
archives of the release by their checksums.

    python scripts/manifests.py dist 0.4.0

The formula `dvn.rb` belongs in a tap, a repository named homebrew-dvn. The three files of
the manifest belong in a pull request to microsoft/winget-pkgs, below
manifests/m/mgao6767/dvn/VERSION."""
from pathlib import Path
import sys

REPOSITORY = "https://github.com/mgao6767/dvn"
SUMMARY = "Version control for large data files"
WINGET = "mgao6767.dvn"


def checksum(dist, target, kind):
    name = f"dvn-{target}.{kind}"
    text = (dist / f"{name}.sha256").read_text(encoding="ascii").split()
    if len(text) != 2 or text[1] != name or len(text[0]) != 64:
        raise SystemExit(f"{name}.sha256 does not name {name}")
    return text[0]


def formula(dist, version):
    def one(target):
        url = f"{REPOSITORY}/releases/download/v{version}/dvn-{target}.tar.gz"
        return f'url "{url}"\n      sha256 "{checksum(dist, target, "tar.gz")}"'
    return f'''class Dvn < Formula
  desc "{SUMMARY}"
  homepage "https://mgao6767.github.io/dvn/"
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
    bin.install "dvn"
  end

  test do
    assert_match version.to_s, shell_output("#{{bin}}/dvn --version")
  end
end
'''


def winget(dist, version):
    target = "x86_64-pc-windows-msvc"
    # The schema the winget repository asks for, named at the top of each file as it wants.
    schema = "1.28.0"
    body = f"PackageIdentifier: {WINGET}\nPackageVersion: {version}\n"

    def head(kind):
        link = f"https://aka.ms/winget-manifest.{kind}.{schema}.schema.json"
        return f"# yaml-language-server: $schema={link}\n\n{body}"

    tail = f"ManifestVersion: {schema}\n"
    return {
        f"{WINGET}.yaml": f"{head('version')}DefaultLocale: en-US\nManifestType: version\n{tail}",
        f"{WINGET}.installer.yaml": f"""{head('installer')}InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: dvn-{version}-{target}\\dvn.exe
  PortableCommandAlias: dvn
Installers:
- Architecture: x64
  InstallerUrl: {REPOSITORY}/releases/download/v{version}/dvn-{target}.zip
  InstallerSha256: {checksum(dist, target, "zip").upper()}
ManifestType: installer
{tail}""",
        f"{WINGET}.locale.en-US.yaml": f"""{head('defaultLocale')}PackageLocale: en-US
Publisher: Adrian Gao
PublisherUrl: https://github.com/mgao6767
PackageName: dvn
PackageUrl: https://mgao6767.github.io/dvn/
License: MIT
LicenseUrl: {REPOSITORY}/blob/v{version}/LICENSE
ShortDescription: {SUMMARY}
Moniker: dvn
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
    files = {"dvn.rb": formula(dist, version)} | winget(dist, version)
    for name, text in files.items():
        (dist / name).write_bytes(text.encode("utf-8"))
        print(dist / name)


if __name__ == "__main__":
    main()
