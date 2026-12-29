"""Build the native dvn CLI, exercise the packaged executable, and write a checksummed archive
and a wheel for pip."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def run(*args, cwd=ROOT, env=None):
    return subprocess.run(args, cwd=cwd, env=env, check=True, stdout=subprocess.PIPE).stdout.decode("utf-8")


def build():
    """Build the CLI with paths that are the same on every computer, and return its path."""
    home = Path.home()
    folders = {ROOT: "dvn",
               Path(os.environ.get("CARGO_HOME", home / ".cargo")): "cargo",
               Path(run("rustc", "--print", "sysroot").strip()): "rust"}
    flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS", "").split("\x1f")
    flags += [f"--remap-path-prefix={path}={name}" for path, name in folders.items()]
    env = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(filter(None, flags))}
    target = ROOT / "target" / "package"
    run("cargo", "build", "--locked", "--release", "-p", "dvn-cli", "--target-dir", str(target), env=env)
    binary = target / "release" / ("dvn.exe" if os.name == "nt" else "dvn")
    contents = binary.read_bytes().lower()
    for path in (home, *folders):
        for text in {str(path), path.as_posix()}:
            if text.lower().encode() in contents:
                raise RuntimeError("the executable contains a path of this computer")
    return binary


def copy_notices(metadata, cli_id, dest):
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    pending = [cli_id]
    seen = set()
    while pending:
        item = pending.pop()
        if item in seen:
            continue
        seen.add(item)
        for dep in nodes[item]["deps"]:
            # What is linked into the executable. Tools that only build it are not.
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                pending.append(dep["pkg"])
        package = packages[item]
        if not package["source"]:
            continue
        source = Path(package["manifest_path"]).parent
        notices = sorted(p for p in source.iterdir() if p.is_file()
                         and p.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "UNLICENSE")))
        if not notices and package["name"] == "alloc-stdlib":
            # This crate lives below alloc-no-stdlib and depends on it. Only
            # the parent crate ships the LICENSE at the root of their repository.
            for dep in nodes[item]["deps"]:
                parent = packages[dep["pkg"]]
                if (parent["name"] == "alloc-no-stdlib" and parent["repository"] == package["repository"]
                        and parent["license"] == package["license"]):
                    notice = Path(parent["manifest_path"]).with_name("LICENSE")
                    if notice.is_file():
                        notices = [notice]
                        break
        if not notices:
            # A package that names a license and leaves out its text gets the text from here.
            license_id = package["license"]
            if license_id == "MIT OR Apache-2.0":
                license_id = "Apache-2.0"
            standard = ROOT / "scripts" / "licenses" / f"{license_id}.txt"
            if not standard.is_file():
                raise RuntimeError(f"missing license text for {package['name']}")
            notices = [standard]
        folder = dest / f"{package['name']}-{package['version']}"
        folder.mkdir(parents=True)
        for notice in notices:
            shutil.copyfile(notice, folder / notice.name)


def smoke(binary, work):
    work.mkdir()
    def dvn(*args):
        return run(str(binary), *args, cwd=work)
    def check_versions(name, before, after):
        dvn("gc")
        dvn("fsck")
        for rev, expected in (("HEAD~1", before), ("HEAD", after)):
            dvn("checkout", rev, "--output", "export", "--", name)
            output = work / "export"
            if output.read_bytes() != expected:
                raise RuntimeError(f"packaged executable could not restore {rev}:{name}")
            output.unlink()

    original = bytes(range(256)) * 2051
    corrected = b"prefix" + original
    path = work / "data"
    dvn("init")
    for i, data in enumerate((original, corrected)):
        path.write_bytes(data)
        if i == 0:
            dvn("add", "--", "data")
        dvn("commit", "-a", "-m", f"revision {i}", "--threads", "2")
    path.unlink()
    check_versions(path.name, original, corrected)
    dvn("restore", path.name)

    # The same script runs again with a correction and then with unchanged inputs.
    # Some programs preserve the file time as well as the length.
    table = work / "loans.csv"
    first = b"loan,rate\n1004,4.89\n"
    second = b"loan,rate\n1004,4.98\n"
    for contents, changed in ((first, True), (second, True), (second, False)):
        table.write_bytes(contents)
        os.utime(table, (1700000000, 1700000000))
        dvn("add", table.name)
        answer = dvn("commit", "-m", "Save loans", "--json")
        if json.loads(answer.splitlines()[0])["new"] is not changed:
            raise RuntimeError(f"unexpected commit after saving {table.name}: {answer}")
    check_versions(table.name, first, second)


# What pip calls each platform. Linux is built on a system with glibc 2.28, and macOS for 11.0.
WHEEL_PLATFORMS = {
    "x86_64-pc-windows-msvc": "win_amd64",
    "x86_64-unknown-linux-gnu": "manylinux_2_28_x86_64",
    "aarch64-unknown-linux-gnu": "manylinux_2_28_aarch64",
    "x86_64-apple-darwin": "macosx_11_0_x86_64",
    "aarch64-apple-darwin": "macosx_11_0_arm64",
}
WHEEL_NAME = "dvn"


LINK = re.compile(r'(\]\(|src(?:set)?=")([^")]+)')


def check_links(text, source, root=None):
    """PyPI has no source tree. The archive must carry the files its guides name."""
    for _, link in LINK.findall(text):
        if link.startswith(("https://", "http://", "#", "mailto:")):
            continue
        if root is None:
            raise RuntimeError(f"{source} needs a full URL for {link}")
        target = (root / source.parent / link.split("#")[0]).resolve()
        if not target.is_relative_to(root) or not target.exists():
            raise RuntimeError(f"{source} links to a missing file: {link}")


def archive_links(folder, version):
    """Keep local links in the archive and point source references at its tag."""
    for page in folder.rglob("*.md"):
        def address(match):
            start, link = match.groups()
            if start != "](" or link.startswith(("https://", "http://", "#", "mailto:")):
                return match.group()
            path, mark, anchor = link.partition("#")
            target = (page.parent / path).resolve()
            if target.exists() or not target.is_relative_to(folder):
                return match.group()
            source = target.relative_to(folder)
            if source.suffix not in (".rs", ".py") and not source.is_relative_to("docs/investigations"):
                return match.group()
            if not (ROOT / source).is_file():
                return match.group()  # check_links will report the broken link.
            return f"{start}https://github.com/mgao6767/dvn/blob/v{version}/{source.as_posix()}{mark}{anchor}"

        text = page.read_text(encoding="utf-8")
        updated = LINK.sub(address, text)
        if text != updated:
            page.write_text(updated, encoding="utf-8")


def wheel_readme(version):
    """Use the repository README. Relative links on PyPI need the release they came from."""
    def address(match):
        start, path = match.groups()
        if start != "](":
            path = path.removeprefix("https://raw.githubusercontent.com/mgao6767/dvn/main/")
        if path.startswith(("https://", "http://", "#", "mailto:")):
            return match.group()
        if start == "](":
            return f"{start}https://github.com/mgao6767/dvn/blob/v{version}/{path}"
        return f"{start}https://raw.githubusercontent.com/mgao6767/dvn/v{version}/{path}"

    text = (ROOT / "README.md").read_text(encoding="utf-8")
    readme = LINK.sub(address, text)
    check_links(readme, "README.md")
    return readme


def wheel(binary, version, host, output, scratch):
    """A wheel with the program alone, so that `pip install dvn` puts `dvn` on the PATH.
    It has no Python in it. The same input gives the same bytes."""
    tag = f"py3-none-{WHEEL_PLATFORMS[host]}"
    info = f"{WHEEL_NAME}-{version}.dist-info"
    metadata = "\n".join([
        "Metadata-Version: 2.1",
        "Name: dvn",
        f"Version: {version}",
        "Summary: Version control for large data files",
        "Home-page: https://github.com/mgao6767/dvn",
        "Project-URL: Documentation, https://mgao6767.github.io/dvn/",
        "Project-URL: Source, https://github.com/mgao6767/dvn",
        "Project-URL: Issues, https://github.com/mgao6767/dvn/issues",
        "License: MIT",
        "Classifier: Programming Language :: Rust",
        "Classifier: Topic :: Scientific/Engineering",
        "Classifier: Topic :: Software Development :: Version Control",
        "Requires-Python: >=3.7",
        "Description-Content-Type: text/markdown",
        "",
        wheel_readme(version),
    ])
    files = [
        (f"{WHEEL_NAME}-{version}.data/scripts/{binary.name}", binary.read_bytes(), 0o755),
        (f"{info}/METADATA", metadata.encode("utf-8"), 0o644),
        (f"{info}/WHEEL", f"Wheel-Version: 1.0\nGenerator: dvn package.py\nRoot-Is-Purelib: false\nTag: {tag}\n".encode(), 0o644),
        (f"{info}/licenses/LICENSE", (ROOT / "LICENSE").read_bytes(), 0o644),
    ]
    record = ""
    for name, data, _ in files:
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
        record += f"{name},sha256={digest},{len(data)}\n"
    record += f"{info}/RECORD,,\n"
    files.append((f"{info}/RECORD", record.encode(), 0o644))
    path = scratch / f"{WHEEL_NAME}-{version}-{tag}.whl"
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as zipped:
        for name, data, mode in files:
            entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.create_system = 3
            entry.external_attr = (0o100000 | mode) << 16
            zipped.writestr(entry, data)
    # Install it as pip would for a user, and run what it put there.
    env = scratch / "wheel-env"
    run(sys.executable, "-m", "venv", str(env))
    bin = env / ("Scripts" if os.name == "nt" else "bin")
    run(str(bin / ("python.exe" if os.name == "nt" else "python")), "-m", "pip", "install",
        "--no-index", "--no-deps", "--disable-pip-version-check", "--quiet", str(path))
    said = run(str(bin / binary.name), "--version").strip()
    if said != f"dvn {version}":
        raise RuntimeError(f"the wheel installed a program that says {said!r}")
    # Compare the two Stata files linked from the README.
    samples = ROOT / "website" / "public" / "samples"
    diff = run(str(bin / binary.name), "diff", "--no-index", "patients_old.dta", "patients_new.dta",
               cwd=samples)
    if "1 added, 1 removed, 1 changed" not in diff or "1380->138" not in diff:
        raise RuntimeError(f"unexpected result for the Stata example: {diff}")
    path.replace(output / path.name)
    print(output / path.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    binary = build()
    host = next(s.removeprefix("host: ") for s in run("rustc", "-vV").splitlines() if s.startswith("host: "))
    # Only the crates that this platform uses.
    metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", host))
    package = next(p for p in metadata["packages"] if p["name"] == "dvn-cli")
    name = f"dvn-{package['version']}-{host}"
    # The archive has no version in its name, so that a link to the latest one stays the same.
    exe = binary.name
    with tempfile.TemporaryDirectory(prefix=".dvn-package-", dir=output) as temp:
        scratch = Path(temp)
        folder = scratch / name
        folder.mkdir()
        shutil.copy2(binary, folder / exe)
        for doc in ("README.md", "LICENSE", "CHANGELOG.md", "CONTRIBUTING.md", "SECURITY.md", "FORMAT.md",
                    "docs/guide.md", "docs/interface.md", "docs/git.md", "docs/protocol.md",
                    "fuzz/README.md", "dvn-cli/tests/workflow.rs"):
            (folder / doc).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / doc, folder / doc)
        # The README links to this guide. Its own links start at the root of the site.
        recipe = Path("website/src/content/docs/recipes/share-a-repository-over-https.md")
        (folder / recipe).parent.mkdir(parents=True, exist_ok=True)
        text = (ROOT / recipe).read_bytes()
        (folder / recipe).write_bytes(text.replace(b"](/", b"](https://mgao6767.github.io/dvn/"))
        for tree in ("benchmarks", "docs/images", "dvn-core/tests/fixtures", "dvn-cli/tests/fixtures"):
            shutil.copytree(ROOT / tree, folder / tree)
        contract = Path("dvn-cli/tests/contract")
        (folder / contract).mkdir()
        for sample in (ROOT / contract).glob("*.txt"):
            shutil.copyfile(sample, folder / contract / sample.name)
        archive_links(folder.resolve(), package["version"])
        copy_notices(metadata, package["id"], folder / "third-party")
        if os.name == "nt":
            archive = scratch / f"dvn-{host}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zipped:
                for entry in sorted(folder.rglob("*")):
                    if entry.is_file():
                        zipped.write(entry, entry.relative_to(scratch))
            with zipfile.ZipFile(archive) as zipped:
                zipped.extractall(scratch / "unpacked")
        else:
            archive = scratch / f"dvn-{host}.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                tar.add(folder, arcname=name)
            with tarfile.open(archive) as tar:
                tar.extractall(scratch / "unpacked", filter="data")
        unpacked = (scratch / "unpacked" / name).resolve()
        for page in unpacked.rglob("*.md"):
            if "third-party" not in page.relative_to(unpacked).parts:
                check_links(page.read_text(encoding="utf-8"), page.relative_to(unpacked), unpacked)
        # An init inside the checkout would add the temporary .dvn to Git's excludes.
        with tempfile.TemporaryDirectory(prefix="dvn-smoke-") as work:
            smoke(unpacked / exe, Path(work) / "project")
        checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
        digest = scratch / (archive.name + ".sha256")
        digest.write_bytes(f"{checksum}  {archive.name}\n".encode("ascii"))
        archive.replace(output / archive.name)
        digest.replace(output / digest.name)
        print(output / archive.name)
        wheel(binary, package["version"], host, output, scratch)


if __name__ == "__main__":
    main()

