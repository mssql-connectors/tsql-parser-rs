#!/usr/bin/env python3
import argparse
import json
import subprocess
from collections import defaultdict
from pathlib import Path


METRICS = ("lines", "regions", "branches")
TARGET_CRATES = frozenset(
    {
        "tsql-api",
        "tsql-differential",
        "tsql-engine",
        "tsql-facade",
        "tsql-lexer",
        "tsql-model",
        "tsql-parser-cli",
    }
)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run cargo-llvm-cov and report exact per-crate production coverage."
    )
    parser.add_argument("--target", type=float, default=95.0)
    parser.add_argument(
        "--enforce",
        action="store_true",
        help="Fail when any maintained crate is below the target.",
    )
    return parser.parse_args()


def is_test_only(relative: Path) -> bool:
    return (
        "tests" in relative.parts
        or relative.name == "parser_tests.rs"
        or relative.name.endswith("_tests.rs")
    )


def metric_totals(summary: dict) -> dict[str, tuple[int, int]]:
    totals = {}
    for metric in METRICS:
        value = summary.get(metric, {})
        totals[metric] = (int(value.get("covered", 0)), int(value.get("count", 0)))
    return totals


def percentage(covered: int, count: int) -> float | None:
    return 100.0 * covered / count if count else None


def format_metric(covered: int, count: int) -> str:
    value = percentage(covered, count)
    return "N/A" if value is None else f"{value:.2f}% ({covered}/{count})"


def main() -> int:
    args = parse_args()
    scripts_dir = Path(__file__).resolve().parent
    workspace = scripts_dir.parent
    repository = workspace
    output_dir = workspace / "target" / "coverage"
    output_dir.mkdir(parents=True, exist_ok=True)
    json_path = output_dir / "llvm-cov.json"
    lcov_path = output_dir / "coverage.lcov"
    markdown_path = output_dir / "coverage-summary.md"

    subprocess.run(
        [
            "cargo",
            "+nightly",
            "llvm-cov",
            "--manifest-path",
            str(workspace / "Cargo.toml"),
            "--workspace",
            "--all-targets",
            "--all-features",
            "--branch",
            "--json",
            "--output-path",
            str(json_path),
        ],
        cwd=repository,
        check=True,
    )
    subprocess.run(
        [
            "cargo",
            "+nightly",
            "llvm-cov",
            "report",
            "--manifest-path",
            str(workspace / "Cargo.toml"),
            "--lcov",
            "--output-path",
            str(lcov_path),
        ],
        cwd=repository,
        check=True,
    )

    report = json.loads(json_path.read_text(encoding="utf-8"))
    coverage = defaultdict(
        lambda: {metric: [0, 0] for metric in METRICS},
    )
    production_files: list[str] = []
    test_only_files: list[str] = []
    for path in (workspace / "crates").rglob("*.rs"):
        relative = path.relative_to(workspace)
        if is_test_only(relative):
            test_only_files.append(str(path.relative_to(repository)))

    for export in report.get("data", []):
        for file_entry in export.get("files", []):
            absolute = Path(file_entry["filename"]).resolve()
            try:
                relative = absolute.relative_to(repository)
            except ValueError:
                continue
            parts = relative.parts
            try:
                crate_index = parts.index("crates")
            except ValueError:
                continue
            if len(parts) <= crate_index + 2:
                continue
            crate = parts[crate_index + 1]
            if is_test_only(Path(*parts[crate_index + 2 :])):
                continue

            production_files.append(str(relative))
            for metric, (covered, count) in metric_totals(file_entry.get("summary", {})).items():
                coverage[crate][metric][0] += covered
                coverage[crate][metric][1] += count

    if not coverage:
        raise SystemExit("cargo-llvm-cov reported no maintained workspace source")

    rows = []
    below_target = []
    for crate in sorted(coverage):
        values = coverage[crate]
        row = [crate]
        for metric in METRICS:
            covered, count = values[metric]
            value = percentage(covered, count)
            row.append(format_metric(covered, count))
            if crate in TARGET_CRATES and value is not None and value < args.target:
                below_target.append((crate, metric, value))
        rows.append(row)

    lines = [
        "# T-SQL parser coverage",
        "",
        f"Target: at least {args.target:.2f}% lines, regions, and branches per maintained crate.",
        "",
        "| Crate | Lines | Regions | Branches |",
        "| --- | ---: | ---: | ---: |",
    ]
    lines.extend(f"| {' | '.join(row)} |" for row in rows)
    lines.extend(
        [
            "",
            "## Classification",
            "",
            f"- Maintained production files measured: {len(sorted(set(production_files)))}.",
            f"- Explicit test-only Rust files: {len(sorted(set(test_only_files)))} "
            "(integration test trees and `*_tests.rs`/`parser_tests.rs`).",
            f"- Coverage-target crates: {len(TARGET_CRATES)} maintained parser surfaces.",
            "- Supporting-tool crates reported but not targeted: `tsql-fuzz` "
            "(the experimental release fuzz/metrics driver).",
            "- Generated Rust files: 0.",
            "- Intentionally untestable production files: 0.",
            "",
            "Inline `#[cfg(test)]` code remains part of its measured source file. "
            "No production directory, generated source, or dependency is excluded.",
        ]
    )
    lines.extend(["", "## Gaps below target", ""])
    if below_target:
        lines.extend(
            f"- `{crate}` {metric}: {value:.2f}% "
            f"({args.target - value:.2f} percentage points below target)."
            for crate, metric, value in below_target
        )
        lines.extend(
            [
                "",
                "The gate is report-only until these gaps are closed and the "
                "measured baseline remains at or above target for two revisions.",
            ]
        )
    else:
        lines.append("- None.")
    markdown_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(markdown_path.read_text(encoding="utf-8"), end="")

    if args.enforce and below_target:
        print("Coverage gate failures:", file=sys.stderr)
        for crate, metric, value in below_target:
            print(f"- {crate} {metric}: {value:.2f}% < {args.target:.2f}%", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    import sys

    raise SystemExit(main())
