#!/usr/bin/env python3
"""Compare parser accept/reject verdicts with a live SQL Server oracle.

The SQL Server container is a CI-only validation oracle. Nothing in the library
or its normal tests depends on it. Each conformance fixture is sent to the
server with SET PARSEONLY ON (client batches split on GO by sqlcmd running
inside the container), and the server verdict is compared with the parser's
verdict for the same dialect.

Examples:
  python3 scripts/sqlserver_oracle.py wait --container NAME
  python3 scripts/sqlserver_oracle.py compare --container NAME --version 2022

The SA password is read from the MSSQL_SA_PASSWORD environment variable.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import time
from typing import Any


ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / "conformance" / "manifest.json"
ALLOWLIST = Path(__file__).with_name("sqlserver_oracle_allowlist.json")
SQLCMD = "/opt/mssql-tools18/bin/sqlcmd"
CATEGORIES = {
    "client-only",
    "recovery-only",
    "requires-objects",
    "parser-disagreement",
}
# Name-resolution and context-validation errors that SQL Server can raise while
# PARSEONLY is on (undeclared variables, missing database or object, RETURN value
# outside a procedure). The text parsed, so they are recorded as binding errors
# and do not make the server verdict a rejection.
BINDING_ERRORS = {137, 178, 207, 208, 911, 1087, 2812, 4104, 4121, 15007, 15151}
MESSAGE = re.compile(r"^Msg (\d+), Level \d+, State \d+", re.MULTILINE)
PARSER_COMMAND = "cargo run --quiet -p tsql-parser-cli --"


class HarnessError(Exception):
    """Infrastructure failure; distinct from a parser/server disagreement."""


def sqlcmd(container: str, args: list[str], sql: str, timeout: int) -> str:
    command = [
        "docker", "exec", "-i", "-e", "SQLCMDPASSWORD", container,
        SQLCMD, "-C", "-S", "localhost", "-U", "sa", "-x", *args,
    ]
    env = dict(os.environ, SQLCMDPASSWORD=os.environ.get("MSSQL_SA_PASSWORD", ""))
    try:
        result = subprocess.run(
            command, input=sql, capture_output=True, text=True,
            timeout=timeout, env=env, check=False,
        )
    except subprocess.TimeoutExpired as error:
        raise HarnessError(f"sqlcmd timed out after {timeout}s") from error
    # sqlcmd exits non-zero for connection failures; batch errors keep exit 0
    # because -b is not used.
    if result.returncode != 0:
        raise HarnessError(f"sqlcmd exited {result.returncode}: {result.stdout}{result.stderr}".strip())
    return result.stdout + result.stderr


def wait(container: str, attempts: int, delay: float) -> str:
    last = ""
    for attempt in range(1, attempts + 1):
        try:
            output = sqlcmd(
                container, ["-h", "-1", "-W"],
                "SET NOCOUNT ON; SELECT @@VERSION;\n", 30,
            )
            if "Microsoft SQL Server" in output:
                return output.strip().splitlines()[0]
            last = output
        except HarnessError as error:
            last = str(error)
        print(f"waiting for {container} ({attempt}/{attempts})", file=sys.stderr)
        time.sleep(delay)
    raise HarnessError(f"{container} not ready after {attempts} attempts: {last}")


def server_verdict(container: str, sql: str) -> dict[str, Any]:
    script = f"SET PARSEONLY ON;\nGO\n{sql}\n"
    output = sqlcmd(container, [], script, 120)
    numbers = [int(number) for number in MESSAGE.findall(output)]
    parse_errors = sorted({n for n in numbers if n not in BINDING_ERRORS})
    binding_errors = sorted({n for n in numbers if n in BINDING_ERRORS})
    return {
        "result": "rejected" if parse_errors else "accepted",
        "parse_errors": parse_errors,
        "binding_errors": binding_errors,
    }


def parser_verdict(command: list[str], version: str, sql_path: Path) -> dict[str, Any]:
    result = subprocess.run(
        [*command, "observe", f"sqlserver-{version}", str(sql_path)],
        capture_output=True, text=True, timeout=120, check=False, cwd=ROOT,
    )
    if result.returncode != 0:
        raise HarnessError(f"parser failed for {sql_path}: {result.stderr.strip()}")
    kind, _, codes = result.stdout.strip().partition(" ")
    if kind not in {"accepted", "rejected", "unsupported"}:
        raise HarnessError(f"unexpected parser output for {sql_path}: {result.stdout!r}")
    return {"result": kind, "codes": [code for code in codes.split(",") if code]}


def load_fixtures() -> list[dict[str, Any]]:
    manifest = json.loads(CORPUS.read_text(encoding="utf-8"))
    fixtures = []
    for relative in manifest["fixtures"]:
        record = json.loads((CORPUS.parent / relative).read_text(encoding="utf-8"))
        fixtures.append({
            "id": record["case_id"],
            "dialect": record["dialect"],
            "sql_path": CORPUS.parent / record["sql_file"],
        })
    return sorted(fixtures, key=lambda fixture: fixture["id"])


def load_allowlist(fixture_ids: set[str]) -> dict[tuple[str, str], dict[str, Any]]:
    entries = json.loads(ALLOWLIST.read_text(encoding="utf-8"))["entries"]
    allowed: dict[tuple[str, str], dict[str, Any]] = {}
    for entry in entries:
        name = entry.get("fixture")
        if name not in fixture_ids:
            raise HarnessError(f"allowlist names unknown fixture {name!r}")
        if entry.get("category") not in CATEGORIES:
            raise HarnessError(f"{name}: category must be one of {sorted(CATEGORIES)}")
        if len(str(entry.get("reason", "")).strip()) < 20:
            raise HarnessError(f"{name}: allowlist entry needs a substantive reason")
        if entry["category"] == "parser-disagreement" and not str(
            entry.get("tracking", "")
        ).startswith("https://github.com/"):
            raise HarnessError(f"{name}: parser-disagreement needs a tracking issue URL")
        versions = entry.get("versions")
        if not versions or not set(versions) <= {"2022", "2025"}:
            raise HarnessError(f"{name}: versions must be a subset of 2022, 2025")
        for version in versions:
            if (name, version) in allowed:
                raise HarnessError(f"{name}/{version}: duplicate allowlist entry")
            allowed[(name, version)] = entry
    return allowed


def compare(args: argparse.Namespace) -> int:
    version = args.version
    banner = wait(args.container, args.attempts, args.delay)
    print(f"oracle: {banner}")
    fixtures = load_fixtures()
    allowed = load_allowlist({fixture["id"] for fixture in fixtures})
    command = shlex.split(args.parser)
    rows, failures, stale, allowlisted = [], [], [], []
    used: set[tuple[str, str]] = set()
    for fixture in fixtures:
        sql = fixture["sql_path"].read_text(encoding="utf-8")
        server = server_verdict(args.container, sql)
        parser = parser_verdict(command, version, fixture["sql_path"])
        agree = (parser["result"] == "accepted") == (server["result"] == "accepted")
        row = {
            "fixture": fixture["id"],
            "fixture_dialect": fixture["dialect"],
            "version": version,
            "server": server,
            "parser": parser,
            "agree": agree,
        }
        entry = allowed.get((fixture["id"], version))
        if entry:
            used.add((fixture["id"], version))
            row["allowlist"] = {"category": entry["category"], "reason": entry["reason"]}
            (stale if agree else allowlisted).append(row)
        elif not agree:
            failures.append(row)
        rows.append(row)
    unused = sorted(key for key in allowed if key[1] == version and key not in used)
    report = {"version": version, "server": banner, "rows": rows}
    if args.report:
        Path(args.report).parent.mkdir(parents=True, exist_ok=True)
        Path(args.report).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for row in failures:
        print(describe("DISAGREEMENT", row))
    for row in allowlisted:
        print(describe("allowlisted", row))
    for row in stale:
        print(describe("STALE-ALLOWLIST (now agrees; remove entry)", row))
    for name, entry_version in unused:
        print(f"STALE-ALLOWLIST {name}/{entry_version}: fixture not compared")
    print(
        f"SQL Server {version}: {len(rows)} fixtures, {len(failures)} disagreements, "
        f"{len(allowlisted)} allowlisted, {len(stale) + len(unused)} stale allowlist entries"
    )
    return 1 if failures or stale or unused else 0


def describe(label: str, row: dict[str, Any]) -> str:
    server, parser = row["server"], row["parser"]
    text = (
        f"{label}: {row['fixture']} [{row['version']}] server={server['result']} "
        f"parse_errors={server['parse_errors']} binding_errors={server['binding_errors']} "
        f"parser={parser['result']} codes={parser['codes']}"
    )
    if "allowlist" in row:
        text += f" ({row['allowlist']['category']}: {row['allowlist']['reason']})"
    return text


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("wait", "compare"):
        command = sub.add_parser(name)
        command.add_argument("--container", required=True)
        command.add_argument("--attempts", type=int, default=45)
        command.add_argument("--delay", type=float, default=4.0)
    sub.choices["compare"].add_argument("--version", choices=["2022", "2025"], required=True)
    sub.choices["compare"].add_argument("--parser", default=PARSER_COMMAND)
    sub.choices["compare"].add_argument("--report")
    args = parser.parse_args()
    if not os.environ.get("MSSQL_SA_PASSWORD"):
        print("MSSQL_SA_PASSWORD must be set", file=sys.stderr)
        return 2
    try:
        if args.command == "wait":
            print(wait(args.container, args.attempts, args.delay))
            return 0
        return compare(args)
    except HarnessError as error:
        print(f"harness error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
