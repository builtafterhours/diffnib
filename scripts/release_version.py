"""Tag-based release versions, following software-factory's release policy."""

import argparse
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TAG = re.compile(r"v(\d+)\.(\d+)\.(\d+)")


def git_tags():
    return subprocess.run(
        ["git", "tag", "--list", "v*"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout.split()


def latest(tags):
    versions = [tuple(map(int, match.groups())) for tag in tags if (match := TAG.fullmatch(tag))]
    return "v" + ".".join(map(str, max(versions))) if versions else None


def next_version(tags, bump="next"):
    if bump not in ("next", "major"):
        raise ValueError(f"unknown bump {bump!r}")
    current = latest(tags)
    if current is None:
        return "1.0.0"
    major, minor, patch = map(int, current[1:].split("."))
    if bump == "major":
        return f"{major + 1}.0.0"
    return f"{major}.{minor + 1}.0" if patch >= 9 else f"{major}.{minor}.{patch + 1}"


def newer(tags):
    """The latest release tag when HEAD does not contain its commit, otherwise None."""
    current = latest(tags)
    if current is None:
        return None
    check = subprocess.run(
        ["git", "merge-base", "--is-ancestor", f"refs/tags/{current}", "HEAD"],
        cwd=ROOT, capture_output=True, text=True,
    )
    if check.returncode == 0:
        return None
    if check.returncode == 1:
        return current
    # Any other status means Git could not compare, so nothing may be published.
    raise SystemExit(f"cannot compare HEAD with {current}: {check.stderr.strip()}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("latest")
    commands.add_parser("newer")
    after = commands.add_parser("next")
    after.add_argument("--bump", choices=["next", "major"], default="next")
    args = parser.parse_args()
    if args.command == "latest":
        print(latest(git_tags()) or "")
    elif args.command == "newer":
        tag = newer(git_tags())
        if tag is not None:
            print(tag)
    else:
        print(next_version(git_tags(), args.bump))


if __name__ == "__main__":
    main()
