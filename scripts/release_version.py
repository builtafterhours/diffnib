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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("latest")
    after = commands.add_parser("next")
    after.add_argument("--bump", choices=["next", "major"], default="next")
    args = parser.parse_args()
    print((latest(git_tags()) or "") if args.command == "latest" else next_version(git_tags(), args.bump))


if __name__ == "__main__":
    main()
