#!/usr/bin/env python3
"""Compare parser accept/reject verdicts with CI-only validation oracles.

The oracles are a live SQL Server container and Microsoft SqlScriptDOM (run by
tools/scriptdom-oracle). Nothing in the library or its normal tests depends on
them. Each conformance fixture (and each inline entry of the divergence registry)
is sent to the server with SET PARSEONLY ON; the ScriptDom results come from a
JSON report. Every result is recorded.

conformance/divergences.json is the reviewed registry of known divergences. The
check is exact in both directions: a fixture whose parser, ScriptDom and SQL
Server verdicts are not all equal must be listed, and a listed entry must match
the observed facts exactly, so an entry that no longer holds (the divergence was
fixed or changed) fails until it is updated or removed.

Examples:
  python3 scripts/sqlserver_oracle.py wait --container NAME
  python3 scripts/sqlserver_oracle.py compare --container NAME --version 2022 \\
    --scriptdom-report target/scriptdom.json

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
import tempfile
import time
from typing import Any


ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / "conformance" / "manifest.json"
REGISTRY = ROOT / "conformance" / "divergences.json"
SQLCMD = "/opt/mssql-tools18/bin/sqlcmd"
CATEGORIES = {
    "recovery-contract",
    "scriptdom-vs-sqlserver",
    "intentional-parser-limitation",
    "known-parser-gap",
}
DIALECTS = ["sqlserver-2022", "sqlserver-2025"]
ID = re.compile(r"^[a-z0-9]+(-[a-z0-9]+)*$")
TRACKING = "https://github.com/mssql-connectors/tsql-parser-rs/issues/"
RESULTS = {"accepted", "rejected"}
# Optional per-oracle facts besides "result".
FACTS = {
    "parser": {"offsets", "statements"},
    "scriptdom": {"offsets", "statements"},
    "sqlserver": {"errors"},
}
# Name-resolution and context-validation errors that SQL Server can raise while
# PARSEONLY is on (undeclared variables, missing database or object, RETURN value
# outside a procedure). The text parsed, so they are recorded as binding errors
# and do not make the server verdict a rejection.
BINDING_ERRORS = {137, 178, 207, 208, 911, 1087, 2812, 4104, 4121, 15007, 15151}
# sqlcmd prints some parse errors (for example 102, 1019 and 1020) as
# "HResult 0x66, Level 15, State 1" without a "Msg" line; the number is the hex value.
MESSAGE = re.compile(
    r"^(?:Msg (\d+)|HResult 0x([0-9A-Fa-f]+)), Level \d+, State \d+", re.MULTILINE
)
UNDECLARED = re.compile(r'Must declare the scalar variable "(@[^"]+)"')
GO_LINE = re.compile(r"^[ \t]*GO[ \t]*(\d+)?[ \t]*$", re.IGNORECASE | re.MULTILINE)
MAX_DECLARE_ROUNDS = 5
PREVIEW_DATABASE = "oracle_preview"
OBSERVATION = re.compile(
    r"^(?P<kind>accepted|rejected)(?: (?P<codes>[A-Z_,]+))?(?: offsets=(?P<offsets>[0-9,]*))?"
    r" statements=(?P<statements>\S*)$"
)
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


def prepare_preview_database(container: str) -> str:
    """Create the scratch database in which SQL Server 2025 parses preview syntax.

    VECTOR_SEARCH is only parsed after PREVIEW_FEATURES is ON, and the setting
    cannot be enabled in a system database, so 2025 parses in a scratch database.
    """
    output = sqlcmd(
        container, ["-b"],
        f"DROP DATABASE IF EXISTS {PREVIEW_DATABASE};\nCREATE DATABASE {PREVIEW_DATABASE};\nGO\nUSE {PREVIEW_DATABASE};\nGO\n"
        "ALTER DATABASE SCOPED CONFIGURATION SET PREVIEW_FEATURES = ON;\nGO\n", 120,
    )
    if MESSAGE.search(output):
        raise HarnessError(f"cannot enable PREVIEW_FEATURES: {output.strip()}")
    return PREVIEW_DATABASE


def error_numbers(output: str) -> list[int]:
    return [
        int(decimal) if decimal else int(hexadecimal, 16)
        for decimal, hexadecimal in MESSAGE.findall(output)
    ]


def run_parseonly(container: str, sql: str, database: str | None = None) -> str:
    # -I sets QUOTED_IDENTIFIER ON, matching ScriptDom's initialQuotedIdentifiers=true.
    args = ["-I", "-d", database] if database else ["-I"]
    return sqlcmd(container, args, f"SET PARSEONLY ON;\nGO\n{sql}\n", 120)


def server_verdict(container: str, sql: str, database: str | None = None) -> dict[str, Any]:
    output = run_parseonly(container, sql, database)
    numbers = error_numbers(output)
    if 137 in numbers:
        # An undeclared variable makes SQL Server skip the rest of the statement
        # and report follow-on syntax errors (e.g. 156 at ELSE, 319 at WITH) or
        # hide real ones (119). Fixtures use free variables, so declare each one
        # reported and re-check the batch to get the engine's real parse verdict.
        numbers = []
        for batch in GO_LINE.split(sql):
            if batch is None or not batch.strip() or batch.strip().isdigit():
                continue
            declared: list[str] = []
            for _ in range(MAX_DECLARE_ROUNDS):
                prefix = f"DECLARE {', '.join(f'{v} sql_variant' for v in declared)};\n" if declared else ""
                output = run_parseonly(container, prefix + batch, database)
                missing = [v for v in UNDECLARED.findall(output) if v not in declared]
                if not missing:
                    break
                declared.extend(sorted(set(missing)))
            numbers.extend(
                n for n in error_numbers(output) if n != 137
            )
            numbers.extend([137] * len(declared))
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
    line = result.stdout.strip()
    if line == "unsupported":
        # Not parsed at all for this dialect; counts as a rejection.
        return {"result": "rejected", "codes": ["unsupported"], "offsets": [], "statements": []}
    parsed = OBSERVATION.match(line)
    if not parsed:
        raise HarnessError(f"unexpected parser output for {sql_path}: {result.stdout!r}")
    offsets = parsed["offsets"]
    statements = parsed["statements"]
    return {
        "result": parsed["kind"],
        "codes": [code for code in (parsed["codes"] or "").split(",") if code],
        "offsets": [int(offset) for offset in offsets.split(",") if offset] if offsets else [],
        "statements": [name for name in statements.split(",") if name],
    }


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


def diverges(expected: dict[str, Any]) -> bool:
    """True when the listed facts describe a real divergence between oracles."""
    parser, dom, server = expected["parser"], expected["scriptdom"], expected["sqlserver"]
    if len({parser["result"], dom["result"], server["result"]}) > 1:
        return True
    if "offsets" in parser and "offsets" in dom and parser["offsets"] != dom["offsets"]:
        return True
    return "statements" in parser and "statements" in dom and len(parser["statements"]) != dom["statements"]


def validate_registry(registry: dict[str, Any], fixture_ids: set[str]) -> list[dict[str, Any]]:
    """Check the registry's structure; the Rust test suite applies the same rules."""
    if registry.get("schema_version") != 1 or not isinstance(registry.get("entries"), list):
        raise HarnessError("divergence registry must have schema_version 1 and an entries list")
    seen: set[str] = set()
    subjects: set[tuple[str, str]] = set()
    for entry in registry["entries"]:
        name = entry.get("id")
        where = f"divergence {name!r}"
        if not isinstance(name, str) or not ID.match(name) or name in seen or name in fixture_ids:
            raise HarnessError(f"{where}: id must be a unique kebab-case name that is not a fixture id")
        seen.add(name)
        allowed = {"id", "fixture", "sql", "dialects", "category", "expected", "reason", "tracking_issue"}
        if set(entry) - allowed:
            raise HarnessError(f"{where}: unknown keys {sorted(set(entry) - allowed)}")
        if ("fixture" in entry) == ("sql" in entry):
            raise HarnessError(f"{where}: give exactly one of fixture or sql")
        if "fixture" in entry and entry["fixture"] not in fixture_ids:
            raise HarnessError(f"{where}: unknown fixture {entry['fixture']!r}")
        if "sql" in entry and not str(entry["sql"]).strip():
            raise HarnessError(f"{where}: sql is empty")
        dialects = entry.get("dialects")
        if not dialects or len(set(dialects)) != len(dialects) or not set(dialects) <= set(DIALECTS):
            raise HarnessError(f"{where}: dialects must be a unique, non-empty subset of {DIALECTS}")
        for dialect in dialects:
            subject = (entry.get("fixture", name), dialect)
            if subject in subjects:
                raise HarnessError(f"{where}: {subject[0]} is already listed for {dialect}")
            subjects.add(subject)
        if entry.get("category") not in CATEGORIES:
            raise HarnessError(f"{where}: category must be one of {sorted(CATEGORIES)}")
        if len(str(entry.get("reason", "")).strip()) < 40:
            raise HarnessError(f"{where}: needs a substantive reason")
        if "tracking_issue" in entry and not str(entry["tracking_issue"]).startswith(TRACKING):
            raise HarnessError(f"{where}: tracking_issue must be a {TRACKING}<n> URL")
        expected = entry.get("expected")
        if not isinstance(expected, dict) or set(expected) != set(FACTS):
            raise HarnessError(f"{where}: expected must describe exactly parser, scriptdom and sqlserver")
        for oracle, facts in expected.items():
            if facts.get("result") not in RESULTS or set(facts) - FACTS[oracle] - {"result"}:
                raise HarnessError(f"{where}: bad {oracle} facts {facts!r}")
        if not diverges(expected):
            raise HarnessError(f"{where}: expected facts do not describe a divergence")
        parser, dom, server = expected["parser"], expected["scriptdom"], expected["sqlserver"]
        category = entry["category"]
        consistent = {
            "recovery-contract": parser["result"] == dom["result"] == "rejected",
            "scriptdom-vs-sqlserver": dom["result"] != server["result"],
            "intentional-parser-limitation": parser["result"] != dom["result"],
            "known-parser-gap": parser["result"] != dom["result"],
        }[category]
        if not consistent:
            raise HarnessError(f"{where}: expected facts do not fit category {category}")
    return registry["entries"]


def load_registry(fixture_ids: set[str]) -> list[dict[str, Any]]:
    return validate_registry(json.loads(REGISTRY.read_text(encoding="utf-8")), fixture_ids)


def load_scriptdom(path: str, version: str) -> tuple[dict[str, dict[str, Any]], str]:
    report = json.loads(Path(path).read_text(encoding="utf-8"))
    rows = {
        row["fixture"]: {
            "result": row["result"],
            "statements": row["statements"],
            "errors": [[e["number"], e["offset"]] for e in row["errors"]],
        }
        for row in report["rows"]
        if row["version"] == version
    }
    return rows, report["scriptdom"]


def observed_facts(parser: dict[str, Any], dom: dict[str, Any], server: dict[str, Any]) -> dict[str, Any]:
    return {
        "parser": {
            "result": parser["result"], "offsets": parser["offsets"], "statements": parser["statements"],
        },
        "scriptdom": {
            "result": dom["result"], "offsets": [offset for _, offset in dom["errors"]],
            "statements": dom["statements"],
        },
        "sqlserver": {"result": server["result"], "errors": server["parse_errors"]},
    }


def mismatches(expected: dict[str, Any], observed: dict[str, Any]) -> list[str]:
    return [
        f"{oracle}.{fact}: expected {value!r}, observed {observed[oracle][fact]!r}"
        for oracle, facts in expected.items()
        for fact, value in facts.items()
        if observed[oracle][fact] != value
    ]


def compare(args: argparse.Namespace) -> int:
    version = args.version
    dialect = f"sqlserver-{version}"
    banner = wait(args.container, args.attempts, args.delay)
    print(f"oracle: {banner}")
    database = prepare_preview_database(args.container) if version == "2025" else None
    scriptdom, scriptdom_version = load_scriptdom(args.scriptdom_report, version)
    print(f"oracle: ScriptDom {scriptdom_version}")
    fixtures = load_fixtures()
    fixture_ids = {fixture["id"] for fixture in fixtures}
    entries = load_registry(fixture_ids)
    inline = {entry["id"]: entry for entry in entries if "sql" in entry}
    if fixture_ids | set(inline) != set(scriptdom):
        raise HarnessError("ScriptDom report does not cover exactly the fixtures and inline entries")
    listed = {
        entry.get("fixture", entry["id"]): entry for entry in entries if dialect in entry["dialects"]
    }
    command = shlex.split(args.parser)
    subjects = [(fixture["id"], fixture["sql_path"], None) for fixture in fixtures]
    subjects += [(name, None, entry["sql"]) for name, entry in sorted(inline.items())]
    rows, unlisted, changed, known, checked = [], [], [], [], set()
    with tempfile.TemporaryDirectory() as scratch:
        for name, path, text in subjects:
            if path is None:
                path = Path(scratch) / f"{name}.sql"
                path.write_text(text, encoding="utf-8")
            if name in inline and dialect not in inline[name]["dialects"]:
                continue
            sql = path.read_text(encoding="utf-8")
            server = server_verdict(args.container, sql, database)
            parser = parser_verdict(command, version, path)
            dom = scriptdom[name]
            observed = observed_facts(parser, dom, server)
            row = {"subject": name, "version": version, "observed": observed, "codes": parser["codes"]}
            entry = listed.get(name)
            if entry:
                checked.add(name)
                row["divergence"] = {"id": entry["id"], "category": entry["category"]}
                problems = mismatches(entry["expected"], observed)
                row["problems"] = problems
                (changed if problems else known).append(row)
            elif len({observed[oracle]["result"] for oracle in observed}) > 1:
                unlisted.append(row)
            rows.append(row)
    report = {
        "version": version, "server": banner, "scriptdom": scriptdom_version, "rows": rows,
    }
    if args.report:
        Path(args.report).parent.mkdir(parents=True, exist_ok=True)
        Path(args.report).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for row in unlisted:
        print(describe("UNLISTED DIVERGENCE (fix it or add a reviewed registry entry)", row))
    for row in changed:
        print(describe("CHANGED DIVERGENCE (update or remove the registry entry)", row))
        for problem in row["problems"]:
            print(f"    {problem}")
    for row in known:
        print(describe("known divergence", row))
    print(
        f"{version}: {len(rows)} subjects, {len(known)} known divergences, "
        f"{len(unlisted)} unlisted, {len(changed)} changed or resolved"
    )
    return 1 if unlisted or changed else 0


def describe(label: str, row: dict[str, Any]) -> str:
    observed = row["observed"]
    text = f"{label}: {row['subject']} [{row['version']}]"
    for oracle, facts in observed.items():
        text += f" | {oracle}={facts['result']}"
        if oracle == "scriptdom":
            text += f" offsets={facts['offsets']}"
        elif oracle == "sqlserver":
            text += f" errors={facts['errors']}"
        else:
            text += f" codes={row['codes']} offsets={facts['offsets']}"
    if "divergence" in row:
        text += f" ({row['divergence']['category']})"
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
    sub.choices["compare"].add_argument("--scriptdom-report", required=True)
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
