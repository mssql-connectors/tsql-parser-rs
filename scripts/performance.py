#!/usr/bin/env python3
import argparse
import ctypes
import json
import os
import platform
import subprocess
import sys
import time
from pathlib import Path
from typing import Callable


FIXTURES = ("query-mix.sql", "procedural-mix.sql")


class ProcessMemoryCounters(ctypes.Structure):
    _fields_ = [
        ("cb", ctypes.c_ulong),
        ("PageFaultCount", ctypes.c_ulong),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
    ]


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Measure parser throughput and sampled peak RSS without budgets."
    )
    parser.add_argument("--iterations", type=int, default=5_000)
    parser.add_argument("--runs", type=int, default=2)
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=Path("target/performance"),
    )
    return parser.parse_args()


def windows_rss(process_id: int) -> int:
    process = ctypes.windll.kernel32.OpenProcess(0x0400 | 0x0010, False, process_id)
    if not process:
        raise ctypes.WinError()
    try:
        counters = ProcessMemoryCounters()
        counters.cb = ctypes.sizeof(counters)
        result = ctypes.windll.psapi.GetProcessMemoryInfo(
            process,
            ctypes.byref(counters),
            counters.cb,
        )
        if not result:
            raise ctypes.WinError()
        return int(counters.PeakWorkingSetSize)
    finally:
        ctypes.windll.kernel32.CloseHandle(process)


def linux_rss(process_id: int) -> int:
    status = Path(f"/proc/{process_id}/status")
    for line in status.read_text(encoding="utf-8").splitlines():
        if line.startswith(("VmHWM:", "VmRSS:")):
            fields = line.split()
            if fields:
                unit = fields[-1]
                value = int(fields[1])
                return value * 1024 if unit == "kB" else value
    raise RuntimeError(f"resident memory unavailable in {status}")


def rss_reader() -> Callable[[int], int]:
    system = platform.system()
    if system == "Windows":
        return windows_rss
    if system == "Linux":
        return linux_rss
    raise SystemExit(f"peak RSS measurement is not implemented for {system}")


def executable_path(workspace: Path) -> Path:
    suffix = ".exe" if os.name == "nt" else ""
    return workspace / "target" / "release" / f"tsql-fuzz{suffix}"


def run_once(binary: Path, fixture: Path, iterations: int) -> dict:
    process = subprocess.Popen(
        [
            str(binary),
            "benchmark",
            "--file",
            str(fixture),
            "--iterations",
            str(iterations),
            "--minimum-runtime-ms",
            "1500",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    read_rss = rss_reader()
    peak_rss = 0
    sample_error = None
    while process.poll() is None:
        try:
            peak_rss = max(peak_rss, read_rss(process.pid))
        except (FileNotFoundError, OSError, RuntimeError) as error:
            sample_error = error
        time.sleep(0.005)
    stdout, stderr = process.communicate()
    if process.returncode != 0:
        raise RuntimeError(
            f"benchmark failed for {fixture.name} with exit {process.returncode}: {stderr.strip()}"
        )
    if peak_rss == 0:
        detail = f": {sample_error}" if sample_error else ""
        raise RuntimeError(f"peak RSS could not be sampled for {fixture.name}{detail}")
    record = json.loads(stdout)
    record["fixture"] = fixture.name
    record["peak_rss_bytes"] = peak_rss
    return record


def render_markdown(report: dict) -> str:
    lines = [
        "# T-SQL parser performance",
        "",
        f"Platform: `{report['platform']}`.",
        "",
        "Performance thresholds are report-only until two stable baselines exist on "
        "each operating system.",
        "",
        "| Fixture | Run | Statements | Elapsed seconds | Statements/second | Peak RSS bytes |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for measurement in report["measurements"]:
        lines.append(
            f"| {measurement['fixture']} | {measurement['run']} | "
            f"{measurement['statements']} | {measurement['elapsed_seconds']:.6f} | "
            f"{measurement['statements_per_second']:.2f} | "
            f"{measurement['peak_rss_bytes']} |"
        )
    lines.extend(
        [
            "",
            "These values are observations from the named host, not universal budgets. "
            "Use the JSON artifact for comparison and baseline review.",
        ]
    )
    return "\n".join(lines) + "\n"


def main() -> int:
    args = parse_args()
    if args.iterations <= 0 or args.runs != 2:
        raise SystemExit("--iterations must be positive and --runs must be exactly 2")
    workspace = Path(__file__).resolve().parent.parent
    subprocess.run(
        ["cargo", "build", "--release", "-p", "tsql-fuzz"],
        cwd=workspace,
        check=True,
    )
    measurements = []
    fixture_dir = workspace / "fuzz" / "performance"
    for fixture_name in FIXTURES:
        fixture = fixture_dir / fixture_name
        for run in range(1, args.runs + 1):
            record = run_once(
                executable_path(workspace),
                fixture,
                args.iterations,
            )
            record["run"] = run
            measurements.append(record)

    report = {
        "schema_version": 1,
        "platform": f"{platform.system()}-{platform.machine()}",
        "budget_policy": "report-only",
        "required_runs": 2,
        "measurements": measurements,
    }
    output_dir = (workspace / args.output_dir).resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    (output_dir / "metrics.json").write_text(
        json.dumps(report, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    (output_dir / "performance-summary.md").write_text(
        render_markdown(report),
        encoding="utf-8",
    )
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
