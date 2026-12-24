"""Build the native rdv CLI, exercise the packaged executable, and write a checksummed archive."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def run(*args, cwd=ROOT, env=None):
    return subprocess.run(args, cwd=cwd, env=env, check=True, stdout=subprocess.PIPE).stdout.decode("utf-8")


def build():
    """Build the CLI with paths that are the same on every computer, and return its path."""
    home = Path.home()
    folders = {ROOT: "rdv",
               Path(os.environ.get("CARGO_HOME", home / ".cargo")): "cargo",
               Path(run("rustc", "--print", "sysroot").strip()): "rust"}
    flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS", "").split("\x1f")
    flags += [f"--remap-path-prefix={path}={name}" for path, name in folders.items()]
    env = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(filter(None, flags))}
    target = ROOT / "target" / "package"
    run("cargo", "build", "--locked", "--release", "-p", "rdv-cli", "--target-dir", str(target), env=env)
    binary = target / "release" / ("rdv.exe" if os.name == "nt" else "rdv")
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
        if not notices:
            raise RuntimeError(f"missing license text for {package['name']}")
        folder = dest / f"{package['name']}-{package['version']}"
        folder.mkdir(parents=True)
        for notice in notices:
            shutil.copyfile(notice, folder / notice.name)


def smoke(binary, work):
    work.mkdir()
    def rdv(*args):
        return run(str(binary), *args, cwd=work)
    original = bytes(range(256)) * 2051
    corrected = b"prefix" + original
    path = work / "data"
    rdv("init")
    for i, data in enumerate((original, corrected)):
        path.write_bytes(data)
        if i == 0:
            rdv("add", "--", "data")
        rdv("commit", "-m", f"revision {i}", "--threads", "2")
    path.unlink()
    rdv("gc")
    rdv("verify")
    for rev, expected in (("HEAD~1", original), ("HEAD", corrected)):
        rdv("checkout", rev, "--output", "export", "--", "data")
        output = work / "export"
        if output.read_bytes() != expected:
            raise RuntimeError(f"packaged executable could not restore {rev}")
        output.unlink()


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
    package = next(p for p in metadata["packages"] if p["name"] == "rdv-cli")
    name = f"rdv-{package['version']}-{host}"
    # The archive has no version in its name, so that a link to the latest one stays the same.
    exe = binary.name
    with tempfile.TemporaryDirectory(prefix=".rdv-package-", dir=output) as temp:
        scratch = Path(temp)
        folder = scratch / name
        folder.mkdir()
        shutil.copy2(binary, folder / exe)
        for doc in ("README.md", "LICENSE", "CHANGELOG.md", "CONTRIBUTING.md", "SECURITY.md", "FORMAT.md",
                    "docs/guide.md", "docs/interface.md", "docs/git.md",
                    "docs/images/logo-light.svg", "docs/images/logo-dark.svg", "docs/images/diff.svg"):
            (folder / doc).parent.mkdir(exist_ok=True)
            shutil.copyfile(ROOT / doc, folder / doc)
        shutil.copytree(ROOT / "benchmarks", folder / "benchmarks")
        fixture = Path("rdv-core/tests/fixtures/record.hex")
        (folder / fixture).parent.mkdir(parents=True)
        shutil.copyfile(ROOT / fixture, folder / fixture)
        cli_fixtures = Path("rdv-cli/tests/fixtures")
        shutil.copytree(ROOT / cli_fixtures, folder / cli_fixtures)
        copy_notices(metadata, package["id"], folder / "third-party")
        if os.name == "nt":
            archive = scratch / f"rdv-{host}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zipped:
                for entry in sorted(folder.rglob("*")):
                    if entry.is_file():
                        zipped.write(entry, entry.relative_to(scratch))
            with zipfile.ZipFile(archive) as zipped:
                zipped.extractall(scratch / "unpacked")
        else:
            archive = scratch / f"rdv-{host}.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                tar.add(folder, arcname=name)
            with tarfile.open(archive) as tar:
                tar.extractall(scratch / "unpacked", filter="data")
        smoke(scratch / "unpacked" / name / exe, scratch / "smoke")
        checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
        digest = scratch / (archive.name + ".sha256")
        digest.write_bytes(f"{checksum}  {archive.name}\n".encode("ascii"))
        archive.replace(output / archive.name)
        digest.replace(output / digest.name)
        print(output / archive.name)


if __name__ == "__main__":
    main()

