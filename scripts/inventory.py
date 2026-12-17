#!/usr/bin/env python3
"""Refresh or validate the offline T-SQL syntax inventory."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from typing import Any


ROOT = Path(__file__).resolve().parents[1]
INVENTORY = ROOT / "inventory"
CATALOG = INVENTORY / "catalog.json"
ENTRIES = INVENTORY / "entries.json"
MANIFEST = INVENTORY / "manifest.json"
REPORT = INVENTORY / "report.md"
CORPUS = ROOT / "conformance" / "manifest.json"


def load(path: Path) -> Any:
    with path.open("r", encoding="utf-8") as source:
        return json.load(source)


def assessments(record: dict[str, Any]) -> list[dict[str, str]]:
    if "profiles" in record:
        profiles = record["profiles"]
    else:
        server = record.get("server_status", record["status"])
        profiles = {
            "sql-server-2022": record.get("sql_server_2022", server),
            "sql-server-2025": record.get("sql_server_2025", server),
            "azure-sql": record.get("azure_sql_status", "out-of-scope"),
            "azure-synapse": record.get("synapse_status", "out-of-scope"),
            "microsoft-fabric": record.get("fabric_status", "out-of-scope"),
        }
    expected = [
        "sql-server-2022",
        "sql-server-2025",
        "azure-sql",
        "azure-synapse",
        "microsoft-fabric",
    ]
    if sorted(profiles) != sorted(expected):
        raise ValueError(f"{record['id']}: profiles must assess all five target profiles")
    expanded = []
    for profile in expected:
        status = profiles[profile]
        if status not in {"covered", "unsupported-gap", "out-of-scope"}:
            raise ValueError(f"{record['id']}: invalid profile status {status!r}")
        if status != "out-of-scope":
            applicability = "applicable"
        elif profile in record.get("reference_applicable_profiles", []):
            applicability = "applicable"
        else:
            applicability = record.get("out_of_scope_applicability", "platform-specific")
        rationale = record.get("profile_rationale", {}).get(profile)
        if rationale is None and status == "out-of-scope":
            rationale = (
                "Outside the initial supported SQL Server 2022/2025 profile; "
                f"{record['rationale']}"
            )
        expanded.append(
            {
                "profile": profile,
                "applicability": applicability,
                "status": status,
                "rationale": rationale or record["rationale"],
                "test_status": (
                    "untested"
                    if status == "out-of-scope"
                    else record["evidence"].get("test_status", "untested")
                ),
            }
        )
    return expanded


def expand_catalog(catalog: dict[str, Any]) -> list[dict[str, Any]]:
    review = catalog["review"]
    reference_review = {
        "status": review["status"],
        "provenance": review["provenance"],
        "reviewers": review["reviewers"],
    }
    expanded = []
    for record in catalog["entries"]:
        reference = record["reference"]
        evidence = record["evidence"]
        expanded.append(
            {
                "id": record["id"],
                "family": record["family"],
                "title": record["title"],
                "status": record["status"],
                "rationale": record["rationale"],
                "assessments": assessments(record),
                "reference": {
                    "title": reference["title"],
                    "url": reference["url"],
                    "page_version": catalog["page_version"],
                    "applicability": reference["applicability"],
                    "retrieved_at": catalog["retrieved_at"],
                    "review": reference_review,
                },
                "evidence": {
                    "parser_paths": evidence.get("parser_paths", []),
                    "fixture_ids": evidence.get("fixture_ids", []),
                    "test_ids": evidence.get("test_ids", []),
                    "original_sql": evidence["original_sql"],
                    "expected_semantics": evidence["expected_semantics"],
                    "expected_diagnostic": evidence.get("expected_diagnostic"),
                    "observed_result": evidence.get("observed_result", "not-run"),
                    "test_status": evidence.get("test_status", "untested"),
                },
                "gap_issue": record.get("gap_issue"),
            }
        )
    ids = [entry["id"] for entry in expanded]
    if len(ids) != len(set(ids)):
        raise ValueError("inventory catalog contains duplicate entry IDs")
    return expanded


def write_json(path: Path, value: Any) -> None:
    path.write_bytes(
        (json.dumps(value, indent=2, ensure_ascii=True) + "\n").encode("utf-8")
    )


def manifest_value(catalog: dict[str, Any], entries: list[dict[str, Any]]) -> dict[str, Any]:
    canonical = json.dumps(entries, separators=(",", ":"), ensure_ascii=True)
    return {
        "schema_version": 1,
        "inventory_revision": catalog["inventory_revision"],
        "generated_at_utc": catalog["generated_at_utc"],
        "source_scope": catalog["source_scope"],
        "entries_file": "entries.json",
        "baseline": {
            "entry_count": len(entries),
            "entries_sha256": hashlib.sha256(canonical.encode()).hexdigest(),
        },
        "review": {
            key: catalog["review"][key]
            for key in [
                "status",
                "license_review_id",
                "privacy_review_id",
                "ip_review_id",
                "reviewers",
            ]
        },
    }


def run_cli(command: str) -> bytes:
    args = [
        "cargo",
        "run",
        "--quiet",
        "-p",
        "tsql-parser-cli",
        "--",
        command,
        str(MANIFEST.relative_to(ROOT)),
        str(CORPUS.relative_to(ROOT)),
    ]
    result = subprocess.run(args, cwd=ROOT, check=False, capture_output=True)
    if result.returncode:
        sys.stderr.buffer.write(result.stderr)
        raise SystemExit(result.returncode)
    return result.stdout


def refresh() -> None:
    catalog = load(CATALOG)
    entries = expand_catalog(catalog)
    write_json(ENTRIES, entries)
    write_json(MANIFEST, manifest_value(catalog, entries))
    REPORT.write_bytes(run_cli("inventory-report"))
    run_cli("inventory")
    print(f"refreshed {len(entries)} inventory entries")


def validate() -> None:
    catalog = load(CATALOG)
    entries = expand_catalog(catalog)
    if entries != load(ENTRIES):
        raise ValueError("entries.json is stale; run scripts/inventory.py refresh")
    expected_manifest = manifest_value(catalog, entries)
    if expected_manifest != load(MANIFEST):
        raise ValueError("manifest.json is stale; run scripts/inventory.py refresh")
    expected = run_cli("inventory-report")
    if expected != REPORT.read_bytes():
        raise ValueError("inventory report.md is stale; run scripts/inventory.py refresh")
    run_cli("inventory")
    print("inventory report and baseline are current")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=["refresh", "validate"])
    args = parser.parse_args()
    try:
        if args.command == "refresh":
            if os.environ.get("INVENTORY_REFRESH_REVIEWED") != "1":
                raise ValueError(
                    "refresh changes the reviewed baseline; set "
                    "INVENTORY_REFRESH_REVIEWED=1 only after source and gap review"
                )
            refresh()
        else:
            validate()
    except (OSError, ValueError, json.JSONDecodeError) as error:
        raise SystemExit(f"inventory {args.command} failed: {error}") from error


if __name__ == "__main__":
    main()
