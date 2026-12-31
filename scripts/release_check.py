#!/usr/bin/env python3
"""Local release-readiness dry run for the Rust workspace.

This tool never publishes, tags, pushes, logs in to a registry, or reads
credentials. It does not choose a versioning policy; it only reports the
current manifest state and runs the existing validation gates.
"""
import argparse
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

GATES = [
    ("check", ["cargo", "check", "--workspace", "--all-targets", "--all-features"]),
    ("format", ["cargo", "fmt", "--all", "--", "--check"]),
    (
        "clippy",
        ["cargo", "clippy", "--workspace", "--all-targets", "--all-features", "--", "-D", "warnings"],
    ),
    ("test", ["cargo", "test", "--workspace", "--all-targets", "--all-features"]),
    ("doctest", ["cargo", "test", "--workspace", "--doc", "--all-features"]),
    ("docs", ["cargo", "doc", "--workspace", "--all-features", "--no-deps"]),
    (
        "conformance",
        ["cargo", "run", "--quiet", "-p", "tsql-parser-cli", "--", "verify", "conformance/manifest.json"],
    ),
    ("inventory", [sys.executable, "scripts/inventory.py", "validate"]),
    (
        "fuzz-smoke",
        [
            sys.executable,
            "scripts/fuzz.py",
            "--seed",
            "322323232",
            "--iterations",
            "500",
            "--max-runtime-ms",
            "5000",
            "--timeout-seconds",
            "90",
            "--reproduction-dir",
            "target/fuzz-smoke",
        ],
    ),
]


def load_manifests(root: Path) -> tuple[dict, list[tuple[Path, dict]]]:
    workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    members = []
    for pattern in workspace["workspace"]["members"]:
        for directory in sorted(root.glob(pattern)):
            manifest = directory / "Cargo.toml"
            members.append((directory, tomllib.loads(manifest.read_text(encoding="utf-8"))))
    return workspace, members


def inherited(value, workspace_package: dict, key: str):
    if isinstance(value, dict) and value.get("workspace"):
        return workspace_package.get(key)
    return value


def static_findings(root: Path) -> list[str]:
    """Return publish blockers found by reading manifests only."""
    workspace, members = load_manifests(root)
    workspace_package = workspace["workspace"].get("package", {})
    names = {manifest["package"]["name"] for _, manifest in members}
    findings = []

    if not any(root.glob("LICENSE*")) and not any(root.glob("COPYING*")):
        findings.append("workspace: no LICENSE file for the declared license")

    for directory, manifest in members:
        package = manifest["package"]
        name = package["name"]
        if package.get("publish") is False:
            continue
        for key in ("version", "license", "description", "repository"):
            if not inherited(package.get(key), workspace_package, key):
                findings.append(f"{name}: missing `{key}` (required or recommended for crates.io)")
        readme = package.get("readme")
        if readme and not (directory / readme).is_file():
            findings.append(f"{name}: readme `{readme}` does not exist")
        for section in ("dependencies", "build-dependencies"):
            for dep, spec in manifest.get(section, {}).items():
                dep_name = spec.get("package", dep) if isinstance(spec, dict) else dep
                if dep_name in names and isinstance(spec, dict) and "path" in spec and "version" not in spec:
                    findings.append(
                        f"{name}: {section} `{dep}` is a path dependency without `version`; "
                        "cargo publish rejects it"
                    )
        # Dev-dependencies without a version are stripped on publish, so they are not blockers.
    return findings


def run(label: str, command: list[str], dry_run: bool) -> bool:
    print(f"==> {label}: {' '.join(command)}", flush=True)
    if dry_run:
        return True
    return subprocess.run(command, cwd=ROOT, check=False).returncode == 0


def package_list_commands(root: Path) -> list[tuple[str, list[str]]]:
    _, members = load_manifests(root)
    return [
        (f"package-list {manifest['package']['name']}",
         ["cargo", "package", "--list", "--locked", "-p", manifest["package"]["name"]])
        for _, manifest in members
        if manifest["package"].get("publish") is not False
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gates", action="store_true", help="run the validation gates (needs cargo)")
    parser.add_argument(
        "--package-list",
        action="store_true",
        help="run `cargo package --list` per crate (local; no upload)",
    )
    parser.add_argument("--print-only", action="store_true", help="print commands without running them")
    args = parser.parse_args()

    ok = True
    findings = static_findings(ROOT)
    print("==> manifest readiness")
    for finding in findings:
        print(f"BLOCKER: {finding}")
    if not findings:
        print("no manifest blockers")
    ok = ok and not findings

    commands = []
    if args.gates:
        commands += GATES
    if args.package_list:
        commands += package_list_commands(ROOT)
    for label, command in commands:
        if not run(label, command, args.print_only):
            print(f"FAILED: {label}")
            ok = False
    print("READY" if ok else "NOT READY (dry run only; nothing was published or tagged)")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
