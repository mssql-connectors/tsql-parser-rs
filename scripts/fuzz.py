#!/usr/bin/env python3
import argparse
import json
import subprocess
from pathlib import Path


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Run the bounded deterministic T-SQL mutator.")
    parser.add_argument("--seed", type=lambda value: int(value, 0), required=True)
    parser.add_argument("--iterations", type=int, default=500)
    parser.add_argument("--max-input-bytes", type=int, default=4096)
    parser.add_argument("--max-runtime-ms", type=int, default=5000)
    parser.add_argument("--timeout-seconds", type=float, default=10.0)
    parser.add_argument(
        "--reproduction-dir",
        type=Path,
        default=Path("target/fuzz-reproductions"),
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    workspace = Path(__file__).resolve().parent.parent
    command = [
        "cargo",
        "run",
        "--quiet",
        "--release",
        "-p",
        "tsql-fuzz",
        "--",
        "fuzz",
        "--seed",
        str(args.seed),
        "--iterations",
        str(args.iterations),
        "--max-input-bytes",
        str(args.max_input_bytes),
        "--max-runtime-ms",
        str(args.max_runtime_ms),
        "--reproduction-dir",
        str(args.reproduction_dir),
    ]
    try:
        completed = subprocess.run(
            command,
            cwd=workspace,
            text=True,
            capture_output=True,
            timeout=args.timeout_seconds,
            check=False,
        )
    except subprocess.TimeoutExpired:
        current = workspace / args.reproduction_dir / "current-input.sql"
        raise SystemExit(
            f"fuzz worker exceeded {args.timeout_seconds} seconds; "
            f"current input preserved at {current}"
        )
    if completed.returncode != 0:
        print(completed.stderr, end="", file=__import__("sys").stderr)
        return completed.returncode
    report = json.loads(completed.stdout)
    output = workspace / args.reproduction_dir / f"seed-{args.seed:016x}.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(report, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
