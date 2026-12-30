"""Run Git and one particular dvn executable in a disposable project."""

import json
import os
import subprocess


def commands(exe, root):
    # Git hooks must find the same build as the commands they accompany.
    env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "DVN_"))}
    env.update(GIT_CEILING_DIRECTORIES=str(root.parent),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_AUTHOR_NAME="Test", GIT_AUTHOR_EMAIL="test@example.org",
               GIT_COMMITTER_NAME="Test", GIT_COMMITTER_EMAIL="test@example.org",
               PATH=str(exe.parent) + os.pathsep + os.environ["PATH"])

    def git(*args, status=0):
        p = subprocess.run(["git", *args], cwd=root, env=env, capture_output=True, timeout=60)
        if p.returncode != status:
            raise ValueError(f"git {args} exited {p.returncode}: {p.stderr!r}")
        return p.stdout

    def dvn(*args, status=0):
        p = subprocess.run([exe, *args], cwd=root, env=env, capture_output=True, timeout=60)
        if p.returncode != status:
            raise ValueError(f"{args} exited {p.returncode}: {p.stderr!r}")
        if status and "--json" in args:
            return json.loads(p.stderr)
        if "--json" in args:
            return [json.loads(line) for line in p.stdout.splitlines()]
        return p.stdout

    return env, git, dvn


def commit(dvn, message):
    lines = dvn("commit", "--json", "-m", message)
    # Updating .gitignore can produce notices before the commit.
    (rev,) = [r["id"] for r in lines if r["type"] == "commit" and r["new"]]
    return rev


def graph(dvn, rev):
    lines = dvn("log", "--json", rev)
    commits = {r["id"]: (r.get("parent"), *r.get("merged", []))
               for r in lines if r["type"] == "commit"}
    if not lines[-1]["complete"] or len(commits) != lines[-1]["commits"]:
        raise ValueError(f"incomplete history at {rev}: {lines}")
    return commits


def clone(exe, writer, reader):
    """Get the Git history and data separately, without the writer's reflogs."""
    _, git, _ = commands(exe, writer)
    git("clone", "-q", ".", str(reader))
    _, _, dvn = commands(exe, reader)
    dvn("git", "on")
    dvn("remote", "add", "origin", "../data.dvn")
    dvn("fetch")
    dvn("checkout", "--lock")
    return dvn
