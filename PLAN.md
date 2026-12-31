# T-SQL parser completion plan

## 1. Target and permanent constraints

Deliver an original Rust 2021 T-SQL lexer, parser, AST, visitor, generator, CLI,
and conformance harness with an explicit, evidence-bounded support declaration
for SQL Server 2022 and 2025. Comprehensive language fidelity is a program
goal, not the current state: the independent inventory is the denominator, and
round trips/source coverage alone cannot establish completeness. Every work
package below has an owner, dependencies, files, corpus minimum, and exit test.

Permanent constraints:

1. Source bytes are the coordinate system. Spans are byte offsets in half-open
   ranges and must be UTF-8 boundaries.
2. Tokens preserve spelling and all trivia. An injected token stream must cover
   the source exactly, including trivia and EOF.
3. Diagnostics are ordered data. Infrastructure and unsupported behavior return
   `EngineError`; malformed syntax may return an AST plus recovery diagnostics.
4. Dialect is explicit in every stage. Version-specific behavior belongs in
   dialect capability data, not scattered parser conditionals.
5. Public model/API changes are semver-sensitive. A feature is never declared
   supported by parsing it into `Unknown`.
6. Runtime code, build scripts, tests, fixtures, and snapshots contain only
   original Rust and reviewed SQL-only data. There is no private runtime,
   implementation, package, service, credential, raw-output, or proprietary test
   dependency. The one exception is the CI-only validation oracles: a
   disposable official SQL Server 2022/2025 container, started with a per-run
   generated password, and Microsoft SqlScriptDOM (pinned NuGet package, run by
   `tools/scriptdom-oracle`) both parse the committed SQL
   (`scripts/sqlserver_oracle.py`). Every result is recorded, and any
   divergence between the parser, ScriptDom and SQL Server must be listed in the
   reviewed registry `conformance/divergences.json` (constraint 6a). Neither oracle
   is ever a library, runtime, build-script, or normal-test dependency, and no
   oracle output, snapshot, or credential is committed or used to regenerate
   expectations.
   6a. `conformance/divergences.json` is the versioned registry of known
   divergences. Each entry names a fixture or inline SQL, dialects, a category
   (`recovery-contract`, `scriptdom-vs-sqlserver`, `intentional-parser-limitation`,
   `known-parser-gap`), the expected result of the parser, ScriptDom and SQL
   Server, a reason, and an optional tracking issue. The assertion is exact both
   ways: an unlisted disagreement fails the oracle job, and an entry that no
   longer matches (the divergence was fixed or changed) fails until it is
   updated or removed. The normal test suite asserts the registry structure and
   the parser-side facts without any oracle. The owner chose to keep the parser's
   recovery contract (keep a recovered statement, report every nested WITH)
   rather than match ScriptDom's first-error behavior; those cases are
   `recovery-contract` entries.
7. A support-family row moves to `supported` only with 100% source/span/no-panic
   invariants and at least 99% agreement on its audited frozen corpus. Known
   exceptions must be construct-specific and issue-linked.

## 2. Architecture and ownership

```text
tsql-model (values)
    ^
    |
tsql-api (traits and stage results)
   ^        ^
   |        |
tsql-lexer  tsql-engine (parser + generator)
   ^          ^
   |          |
   +---- tsql-facade ----+--> tsql-parser-cli
              ^
              |
      tsql-differential is composed only through public values and traits
             +
             +--> tsql-fuzz is a release-only randomized/metrics driver
```

Dependency direction is fixed:

- `tsql-model` owns value types and has no workspace dependency.
- `tsql-api` owns interfaces and cross-stage results; it depends only on model.
- `tsql-lexer` owns lexical behavior.
- `tsql-engine` owns parser/generator behavior and cannot expose parser-private
  state.
- `tsql-facade` owns public default/injected wiring and re-exports.
- `tsql-differential` owns approved corpus, snapshot, normalization, and metrics
  contracts; it never depends on the concrete facade.
- `tsql-parser-cli` owns commands and exit codes.
- `tsql-fuzz` depends only on public parser, facade, and normalization surfaces;
  it owns deterministic mutation, invariant checks, reproductions, and metrics.

New production crates require an ownership statement and dependency review.

Release hardening is complete only when deterministic PR/push smoke is bounded,
Linux and Windows nightly randomized runs are bounded and artifact-producing,
all discovered crashes or invariant failures have approved minimized fixtures,
and two fixture baselines for throughput and peak RSS have been observed per
platform. Performance thresholds remain report-only until two stable CI
baselines have been reviewed.

## 3. Measured implementation profile and independent inventory

The canonical fidelity denominator is the [syntax inventory](inventory/README.md):
[entries](inventory/entries.json), [schema](inventory/schema.json), and
[per-family/profile report](inventory/report.md). Its 84 reviewed statement and
production units come from official Microsoft Learn references, not the
current AST. Every unit is `covered`, `unsupported-gap`, or `out-of-scope`.
The SQL Server 2022 inventory currently has 40 covered, 31 unsupported gaps,
13 out-of-scope entries, and 26 applicable untested gaps; SQL Server 2025 has
40 covered, 34 unsupported, 10 out-of-scope, and 29 untested. Azure SQL,
Synapse, and Fabric are separately listed and not supported profiles.

The table below is a legacy implementation-register view. `implemented` means
parser code exists in that bounded slice; it does **not** mean a complete
grammar claim. No row can move to `supported` until all linked inventory units
meet independent positive/negative/boundary, AST/diagnostic, recovery,
generator/visitor, provenance, and denominator gates.

Status terms:

- `implemented`: code exists, but the corpus/metric gate is not yet sufficient
  for a public support claim.
- `experimental`: finite positive/negative coverage exists and regressions are
  tracked, but the declaration threshold is not met.
- `supported`: completion criteria pass and the row has a reviewed corpus
  denominator.
- `unsupported`: explicit error/diagnostic; no fabricated AST.

The committed corpus has 75 reviewed fixtures across SQL Server 2022 and 2025.
It covers the frozen framing cases, INSERT/VALUES/OUTPUT, UPDATE/DELETE/MERGE
including invalid forms and recovery, 18 original procedural/EXEC/cursor fixtures,
plus original query fixtures for operators, functions and
casts, predicates and subqueries, windows, CTE/set operations, joins/APPLY,
PIVOT/UNPIVOT, projections/grouping, query tails, malformed recovery, and
original DDL/security tables, objects, programs, temporal/versioned storage,
principals, permissions, and recovery cases, plus 10 specialized fixtures for
bulk, backup/restore, external, database/session/system, types, JSON/XML,
graph, and malformed recovery.

The current parser-support profile is `parser-specialized-v1`, layered on
`parser-ddl-security-v1`, `parser-procedural-v1`, `parser-query-dml-v1`, and
`parser-core-batching-v1`. It freezes:

- `Script -> Batch -> Statement` as the public ownership model;
- a batch's optional case-insensitive, line-leading `GO` separator with an
  optional positive decimal repeat count;
- semicolons as explicit `Empty` statement boundaries, plus recovery `Error`
  statements for malformed supported framing;
- source byte spans on scripts, batches, separators, statements, and expressions;
- exact lexer token/trivia preservation and deterministic parser recovery; and
- the complete query/expression AST and the declared INSERT/VALUES/OUTPUT slice,
  with table/query/JSON/XML options, the procedural/control-flow AST, shared
  standalone/INSERT EXEC grammar, common cursor lifecycle grammar, the typed
  DDL object/table/constraint/index/program/principal AST, shared query and
  procedural bodies, and permission targets, with all undeclared variants
  returning an explicit error; and
- schema 5 semantic conformance observations for all public query, DML, EXEC,
  procedural, transaction, cursor, DDL, security, specialized-command, type,
  JSON/XML rowset, and graph nodes. Specialized additions use
  `public-neutral-normalizer-v7`/profile version 7.

| Family | SQL Server 2022 | SQL Server 2025 | Completion criterion |
| --- | --- | --- | --- |
| Source/span/model contracts | implemented | implemented | no unsafe code; public constructors, span, dialect, token, AST, and visitor behavior tested |
| Dependency injection | supported | supported | replaced lexer/parser/generator complete through public facade with explicit unsupported behavior |
| Lexer: whitespace/comments/trivia | implemented | implemented | exact source reconstruction, nested block comments, all newline forms, malformed delimiters |
| Lexer: identifiers/literals/operators | implemented | implemented | documented token families, UTF-8 boundaries, positive/negative/boundary corpus, no source loss |
| Current expressions | implemented | implemented | literals, multipart names, four unary and supported binary operators, parentheses, exact spans |
| Current `SELECT` slice | implemented | implemented | multiple semicolon-delimited or boundary-delimited statements, expression list, one `FROM` name, `WHERE`, `ORDER BY`, diagnostics, no unsupported AST fabrication |
| Current generator | implemented | implemented | all profile AST variants represented by supported grammar, including batches, `GO`, repeat counts, semicolons; unsupported/error variants fail |
| Visitor for current AST | implemented | implemented | scripts, batches, separators, statements, selects, expressions, names, and identifiers reached once in deterministic pre-order |
| Reviewed conformance/snapshots | implemented | implemented | schema 5 semantic AST, token/trivia/spans/diagnostics, hashes/reviews/profile/inventory validated |
| Script/batches and `GO` | implemented | implemented | `parser-core-batching-v1`: LF/CRLF/CR boundaries, case-insensitive `GO`, positive repeat counts, comments/strings/identifiers excluded, deterministic recovery and spans |
| SELECT: modifiers/aliases/wildcards | implemented | implemented | `ALL`, `DISTINCT`, `TOP`, aliases, wildcard qualification, `INTO`, `OPTION` |
| SELECT: grouping/query combination | implemented | implemented | `GROUP BY`, `HAVING`, `UNION`, `INTERSECT`, `EXCEPT`, nested/subqueries, set semantics |
| SELECT: joins and table sources | implemented | implemented | all join forms, derived/function sources, `APPLY`, `PIVOT`/`UNPIVOT`; syntax-level table hints |
| Expressions: complete operators | implemented | implemented | unary/bitwise/arithmetic/comparison/logical, `IS [NOT] DISTINCT FROM`, predicates, `IN`/`BETWEEN`/`LIKE`/`EXISTS`/`CASE`; audited precedence and associativity |
| Expressions: calls/types/collections | implemented | implemented | multipart calls, `CAST`/`CONVERT`, subqueries, `COLLATE`, `AT TIME ZONE`, strict rejection of unsupported JSON arrow operators, version-gated 2025 regexp/vector scalar functions |
| CTE/window/analytic query forms | implemented | implemented | nonrecursive CTEs, window clauses, analytic calls, ordering frames |
| Variables/assignments | implemented | implemented | local variables, `DECLARE`, variable/compound `SET`, and `SELECT` assignment; SET-option configuration remains explicit unsupported |
| DML: INSERT/VALUES/OUTPUT | implemented | implemented | targets/column lists, `TOP`, CTEs, single/multi-row/default values, SELECT and comma-delimited EXEC sources, OUTPUT/OUTPUT INTO, query options, spans/recovery/generation/round trip |
| DML: UPDATE/DELETE | implemented | implemented | join targets, assignments, DELETE/UPDATE forms, hints, OUTPUT, options, recovery, generation, visitor and round trip |
| DML: MERGE | implemented | implemented | target/source, ON predicate, conditional WHEN clauses, valid action/category pairs, VALUES sources, OUTPUT, options, terminator diagnostics, generation and round trip |
| DDL/schema/program objects | implemented | implemented | schema transfer; table columns/default/identity/computed/temporal/inline and table constraints; index/view/synonym/sequence/type options; explicit unsupported CLR and specialized storage forms |
| Security/permissions | implemented | implemented | users/logins/roles/application roles/certificates/keys, role membership, and `GRANT`/`DENY`/`REVOKE` with classes, columns, grant options, cascades, and grantors |
| Transactions/concurrency | implemented | implemented | BEGIN/COMMIT/ROLLBACK/SAVE transaction families; distributed, mark and table locking variants remain explicit unsupported |
| Control flow/procedural batches | implemented | implemented | nested `BEGIN/END`, `IF`, `WHILE`, `BREAK`, `CONTINUE`, `RETURN`, `GOTO`, labels, and WAITFOR DELAY/TIME with recovery and generation |
| Error handling/dynamic execution | implemented | implemented | `TRY/CATCH`, `THROW`, `RAISERROR`, stored/dynamic EXEC, return status, named/positional/OUTPUT parameters, and shared INSERT/EXEC |
| Stored programs and triggers | implemented | implemented | create/alter/drop procedures/functions/triggers, parameters/defaults, query/procedural bodies and options; CLR shapes remain explicit unsupported |
| Cursors | implemented | implemented | variable/named declaration, local/global and common options, OPEN/FETCH/CLOSE/DEALLOCATE; CURRENT OF remains explicit unsupported |
| Bulk/import/export/utility | implemented | implemented | `BULK INSERT`, `OPENROWSET(BULK)`, database/log backup and restore, DBCC/KILL/CHECKPOINT/RECONFIGURE/SHUTDOWN/TRUNCATE, trigger controls, external objects, database/session commands, and 10 reviewed specialized fixtures |
| Type-version features | implemented | implemented | compound/max/precision/scale types, XML schema collections, spatial/hierarchy/geography, temporal/history, graph NODE/EDGE/CONNECTION/MATCH, typed `OPENJSON` rowsets, `OPENXML` and `OPENROWSET(BULK)`; native JSON/vector gated to 2025 |
| Query generation/round trip | implemented | implemented | every query AST variant, precedence, semantics, idempotence and visitor equality |
| Fuzz/performance | experimental | experimental | 500-iteration deterministic malformed-recovery smoke with a fixed five-second budget; nightly randomized fuzz and RSS accounting tracked in #11 |
| Cross-platform release gates | implemented | implemented | Linux+Windows stable CI, strict docs/lint/tests, corpus, measured coverage, audit and contract checks |

`OPENJSON` support here is the typed rowset form: JSON input and optional path
arguments, optional `WITH` column definitions with optional `COLLATE`, literal
column paths, `AS JSON`, aliases, visitors, spans, recovery, and generation for
both SQL Server profiles. The model mirrors ScriptDom's `OpenJsonTableReference`:
an absent `WITH` clause is an empty column list, `WITH ()` is a syntax error, and
a malformed source is retained as a generic `OPENJSON` function source with
diagnostics (never generated). `AS JSON` and `COLLATE` are accepted on any
declared type because ScriptDom and `PARSEONLY` accept them; SQL Server reports
error 13618/447 only at compile time. It does not cover `FOR JSON` query output
or imply runtime type/compatibility validation. The proposed broader catalog entry `json-openjson-for` remains an
unsupported gap for later integration; see [PR #33](https://github.com/mssql-connectors/tsql-parser-rs/pull/33).

### Bounded platform exclusion evidence (issue #32)

This is capability data, not a platform profile/API or a complete inventory.
`Dialect::sql_server` still selects only SQL Server 2022/2025. Platform
availability below never means parser support. This tranche of
[issue #32](https://github.com/mssql-connectors/tsql-parser-rs/issues/32) leaves
the broad issue open.

All references were retrieved **2026-12-09** from the official MicrosoftDocs
authoring sources linked below; rendered `learn.microsoft.com` pages could not
be retrieved in the hosted sandbox (DNS failure). Monikers describe document
scope, not sufficient evidence of feature support by themselves.

| Reference / Learn URL | Retrieved source / document scope |
| --- | --- |
| [A: CTAS](https://learn.microsoft.com/en-us/sql/t-sql/statements/create-table-as-select-azure-sql-data-warehouse?view=azure-sqldw-latest), also `view=fabric` | [Source](https://raw.githubusercontent.com/MicrosoftDocs/sql-docs/live/docs/t-sql/statements/create-table-as-select-azure-sql-data-warehouse.md), `ms.date` 2026-05-01; `=azure-sqldw-latest \|\| =fabric`. Dedicated-pool distribution option is required; Fabric examples also show bare `CREATE TABLE ... AS SELECT`. |
| [B: COPY INTO](https://learn.microsoft.com/en-us/sql/t-sql/statements/copy-into-transact-sql?view=azure-sqldw-latest), also `view=fabric` | [Source](https://raw.githubusercontent.com/MicrosoftDocs/sql-docs/live/docs/t-sql/statements/copy-into-transact-sql.md), 2026-09-16; `=azure-sqldw-latest \|\| =fabric`; separate per-moniker grammars, not a common bulk-load profile. |
| [C: WITH CTE](https://learn.microsoft.com/en-us/sql/t-sql/queries/with-common-table-expression-transact-sql?view=sql-server-ver17) | [Source](https://raw.githubusercontent.com/MicrosoftDocs/sql-docs/live/docs/t-sql/queries/with-common-table-expression-transact-sql.md), 2026-04-10; SQL Server 2017+, Azure SQL Database/MI, Synapse, Fabric and `fabric-sqldb`. Explicitly prohibits another WITH inside a CTE definition, including subqueries; links separately to Fabric nesting. |
| [D: Nested CTE](https://learn.microsoft.com/en-us/sql/t-sql/queries/nested-common-table-expression?view=fabric) | [Source](https://raw.githubusercontent.com/MicrosoftDocs/sql-docs/live/docs/t-sql/queries/nested-common-table-expression.md), 2025-09-11; blank `monikerRange`, explicit Fabric Warehouse/SQL analytics endpoint applicability include and prose. |
| [E: Fabric surface area](https://learn.microsoft.com/en-us/fabric/data-warehouse/tsql-surface-area) | [Source](https://raw.githubusercontent.com/MicrosoftDocs/fabric-docs/main/docs/data-warehouse/tsql-surface-area.md), 2026-09-16; Warehouse and Lakehouse SQL analytics endpoint, not SQL database. Nested CTE is preview; MERGE is generally available (not changed here). |
| [F: Synapse feature comparison](https://learn.microsoft.com/en-us/azure/synapse-analytics/sql/overview-features) | [Source](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/main/articles/synapse-analytics/sql/overview-features.md), 2026-10-05; separate dedicated/serverless columns explicitly exclude serverless CTAS and data loading, while allowing CETAS (a different statement). |
| [G: Azure SQL Database vs MI](https://learn.microsoft.com/en-us/azure/azure-sql/database/features-comparison) | [Source](https://raw.githubusercontent.com/MicrosoftDocs/sql-docs/live/azure-sql/database/features-comparison.md), 2026-10-30; `=azuresql \|\| =azuresql-db \|\| =azuresql-mi`; shared engine does not imply identical surface area. |
| [H: Fabric SQL database limitations](https://learn.microsoft.com/en-us/fabric/database/sql/limitations) | [Source](https://raw.githubusercontent.com/MicrosoftDocs/fabric-docs/main/docs/database/sql/limitations.md), 2026-08-24; SQL database only. Bulk import differs from Azure SQL Database (OneLake OPENROWSET versus Blob); not Warehouse COPY INTO evidence. |
| [I: CREATE TABLE](https://learn.microsoft.com/en-us/sql/t-sql/statements/create-table-transact-sql?view=sql-server-ver17) / [SELECT INTO](https://learn.microsoft.com/en-us/sql/t-sql/queries/select-into-clause-transact-sql?view=sql-server-ver17) | [CREATE source](https://raw.githubusercontent.com/MicrosoftDocs/sql-docs/live/docs/t-sql/statements/create-table-transact-sql.md), [SELECT INTO source](https://raw.githubusercontent.com/MicrosoftDocs/sql-docs/live/docs/t-sql/queries/select-into-clause-transact-sql.md); standard SQL Server/Azure grammar requires column definitions, not an AS SELECT production. SELECT INTO is the shared control, not a CTAS synonym. |

| Product surface | CTAS applicability | COPY INTO applicability | Nested CTE applicability | Platform evidence status |
| --- | --- | --- | --- | --- |
| SQL Server 2022 / 2025 | Outside standard CREATE TABLE grammar [I] | Not in the documented COPY surfaces [B]; not a ban on BULK INSERT | Explicit CTE restriction [C] | Grammar/prose evidence; parser executions below, no database-server execution |
| Azure SQL Database | Standard CREATE TABLE, not CTAS [I] | Not established for this surface by [B]; bulk import is separately documented [G,H] | Explicit restriction [C] | Documentation only; no Azure parser profile or service execution |
| Azure SQL Managed Instance | Standard CREATE TABLE, not CTAS [I] | Not established for this surface by [B]; do not inherit Warehouse syntax from shared engine [G] | Explicit restriction [C] | Documentation only; MI tracked separately from Database |
| Synapse dedicated SQL pool | Available, requires distribution option [A] | Available [B,F] | Explicit Synapse restriction [C] | Explicit grammar/prose; no service execution |
| Synapse serverless SQL pool | Explicitly unavailable [A,F] | No data loading into pool [F], distinct from CETAS export | No nested extension established; shared restriction [C] | Explicit CTAS/load exclusion; no service execution |
| Fabric Warehouse | Available, distinct Fabric grammar [A] | Available, distinct Fabric options [B] | Available, **preview** [D,E] | Explicit grammar/prose; no service execution |
| Fabric Lakehouse SQL analytics endpoint | No table creation [E] | No table DML [E]; COPY exclusion follows from writable-target requirement [B] | Available, **preview** [D,E] | CTAS/nested explicit; COPY target-based inference, not a verbatim exclusion |
| Fabric SQL database | Standard CREATE TABLE grammar [I], not evidence of Warehouse CTAS | Not established by [B,H]; explicit product-specific exclusion still unverified | Shared restriction [C]; [D,E] do not extend Warehouse preview to SQL database | Separate surface [H]; no inferred support from common engine or missing badges |

Implementation/evidence status is deliberately separate from platform availability:

| Representative family | SQL Server 2022/2025 implementation status | Executable evidence |
| --- | --- | --- |
| CTAS | Excluded by existing diagnostics; no production change | `ctas_is_rejected_and_following_statements_survive`: Fabric bare form, Synapse distribution form, comments and malformed form; `PARSER_EXPECTED_TOKEN: expected table element` |
| COPY INTO | Existing recovered error, no generic successful AST; no production change | `copy_into_is_rejected_and_following_statements_survive`: CSV/Parquet, mixed case/comments and malformed forms; initial `Statement::Error` and `PARSER_RECOVERED_ERROR` |
| WITH clause in a parenthesized subquery (CTE body, derived table/`APPLY`, scalar subquery, `EXISTS`, `IN`) and in view-body, cursor-`FOR` or `INSERT` queries that nest or place a WITH | Previously accepted accidentally; now `PARSER_EXPECTED_TOKEN` from the single `parse_subquery_select` guard. Reference: Microsoft SqlScriptDom (`Microsoft.SqlServer.TransactSql.ScriptDom` 180.154.0), error 46010 at the WITH token for CTE bodies/`EXISTS` and at the opening parenthesis elsewhere; the parser reports at the same offset. Live SQL Server 2022/2025 agree on every case (Msg 156/319/102) | `nested_cte_is_not_successful_sql_server_syntax` (direct nesting, trivia, depth, malformed body, no semicolon); `with_clause_in_any_subquery_is_rejected_at_scriptdom_offsets` (each placement plus nested WITH in view/cursor and `INSERT ... WITH`, exact ScriptDom offsets); `scriptdom_accepted_with_placements_parse_without_diagnostics` (view, cursor, `WITH ... INSERT`) |
| Shared SQL Server syntax / boundaries | Preserved; no global keyword bans | `shared_sql_server_controls_remain_typed_and_generate`: typed CREATE TABLE, SELECT INTO, sequential/recursive CTE, derived SELECT, table hint, quoted names/strings and generation/reparse. Exclusion tests assert following SELECT 901/902 source spans and GO repeat count 2; `platform_exclusions_preserve_eof_and_unterminated_batch_boundaries` tests EOF and direct GO without semicolons. |

Tests live in
[`crates/tsql-engine/tests/platform_exclusions.rs`](crates/tsql-engine/tests/platform_exclusions.rs).
Diagnostics make the nested query unsuccessful; the parser still traverses it
to retain source spans and following statements. A diagnostic-bearing partial
typed AST is not platform support. SqlScriptDom (the owner-selected reference,
package 180.154.0, `TSql160Parser`/`TSql170Parser` with quoted identifiers on)
differs in recovery: it returns a `TSqlScript` fragment whose statement list
omits the rejected statement (earlier complete statements are kept) and reports
only the first error, whereas this parser keeps a diagnostic-bearing recovered
statement and reports each nested WITH. The repo recovery contract is unchanged.
The package (the latest on NuGet, built from commit `bbfdd03c`, which the
public GitHub repository does not expose) was not compared with GitHub `main`
(`7ab66e5`, 2026-12-29), so unreleased grammar changes are unverified. `INSERT ... WITH ... SELECT` is rejected by
SqlScriptDom and SQL Server and by this parser.

#### Author handoff and validation

Base: `829de1167b6fb784be28a311913b6b53d6fe5491`; author branch:
`copilot/issue-32-bounded-first-tranche`,
[draft PR #49](https://github.com/mssql-connectors/tsql-parser-rs/pull/49).
Dispatch claim: `issue-pickup:mssql-connectors/tsql-parser-rs:32:v1`;
[monitor receipt](https://github.com/mssql-connectors/tsql-parser-rs/issues/32#issuecomment-7554263266).

Intent/invariants: distinguish documented capabilities before expanding APIs.
Only the demonstrated nested-WITH acceptance changes (originally direct nesting, extended to every subquery placement SQL Server rejects); preserve normal
SQL Server CTEs, table hints, spans, recovery and both version profiles. Rejecting
every WITH/COPY/AS token would reject shared syntax; adding global platform
profiles would make unsupported claims. Data plus executable exclusions is the
smaller alternative. Reuse `expected_token` and existing query traversal rather
than introducing a token bucket, synchronization policy, AST type or profile.

Baseline production parser, with original tests added:
`cargo test -p tsql-engine --test platform_exclusions -- --nocapture`:
**3 passed, 1 failed**, `SqlServer2022: nested CTE silently accepted: []`.
The 2025 CLI likewise printed `parsed 1 statement(s)` for
`WITH outer_cte AS (WITH inner_cte AS (SELECT 1 AS id) SELECT id FROM inner_cte) SELECT id FROM outer_cte;`.
CTAS/COPY already rejected and retained both following controls. An earlier
test-only compile attempt used non-optional span/repeat fields and failed;
corrected before this behavioral baseline. A later inner-test placement warning
was corrected and the boundary test executed, not counted as passing while hidden.
Local transcript references: `/tmp/issue32-baseline.log`,
`/tmp/issue32-focused.log`, `/tmp/issue32-query.log` (ephemeral).

Execution ledger, 2026-12-09, isolated Linux hosted worker, working directory
`/home/runner/work/tsql-parser-rs/tsql-parser-rs`. Validated code head:
`2451ab21da212a2f0786c3e395290899eb240fa3`; subsequent ledger edits are docs-only.
Full validation transcript: `/tmp/issue32-validation.log` (ephemeral);
commands and durable result summaries:

| Executed command | Result |
| --- | --- |
| `cargo test -p tsql-engine --test platform_exclusions -- --nocapture` | Final 5 tests pass; both profiles exercised |
| `cargo test -p tsql-engine --test query_grammar` | 8 existing tests pass |
| `cargo check --workspace --all-targets --all-features` | Pass |
| `cargo fmt --all -- --check` | Pass after applying `cargo fmt --all` |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | Pass |
| `cargo test --workspace --all-targets --all-features` | 225 passed, zero failed/ignored |
| `cargo test --workspace --doc --all-features` | 5 passed, zero failed/ignored |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps` | Pass |
| `cargo run --quiet -p tsql-parser-cli -- verify conformance/manifest.json` | 75 original reviewed fixtures verified, no snapshots changed |
| `python scripts/fuzz.py --seed 322323232 --iterations 500 --max-runtime-ms 5000 --timeout-seconds 90 --reproduction-dir target/fuzz-smoke` | Pass: 500 iterations, 2023 mutations, max input 4096 bytes, elapsed 118 ms (not a benchmark) |
| `cargo run --quiet -p tsql-parser-cli -- parse 'WITH outer_cte AS (WITH inner_cte AS (SELECT 1 AS id) SELECT id FROM inner_cte) SELECT id FROM outer_cte;'` | Manual after-fix check: exit 1, expected nested-CTE diagnostic; before fix exit 0 |
| `cargo run --quiet -p tsql-parser-cli -- generate 'WITH first_cte AS (SELECT 1 AS id), second_cte AS (SELECT id FROM first_cte) SELECT id FROM second_cte;'` | Exit 0, generated same sequential CTE SQL |
| Secret scan of all three changed files; CodeQL Rust analysis | No secrets; zero alerts |
| Read-only automated diff review | No significant findings; not human approval |

Exact code-head
[PR CI run](https://github.com/mssql-connectors/tsql-parser-rs/actions/runs/48325255300)
and [push run](https://github.com/mssql-connectors/tsql-parser-rs/actions/runs/48325243927):
`action_required`, zero check runs/jobs; log API reports no failed jobs because
none ran. **Not passing CI.** No bypass, retry or workflow dispatch performed.
Not run: Windows execution, coverage measurement, long release/nightly fuzz,
performance benchmarks, live SQL Server/Azure/Synapse/Fabric service execution.
These results establish local parser behavior, not service conformance or a
complete platform support claim. A maintainer must enable relevant exact-head CI.

No dependencies, I/O, credentials, dispatch, workflows, public types or policy
files change. The added branch is constant-time per CTE definition; one existing
diagnostic allocation per nested WITH, linear in encountered nesting.
Existing recursive traversal/resource limits are unchanged, not certified safe
for arbitrary depth by these small tests. Resource-hardening work remains
separate; no performance improvement or benchmark result is claimed.

Future integration only:
[PR #33](https://github.com/mssql-connectors/tsql-parser-rs/pull/33) at
`42d153a18583d3d34e7ff3571ab0489886bcee53` owns inventory schema/catalog/reporting.
Its stable `ddl-synapse-fabric-ctas` and `dml-copy-into` entries can reference
these tests/provenance after review. No existing dedicated nested-CTE ID was
found in the inspected catalog; future additions belong there, not a parallel
inventory here.
`query-fabric-from-first` and `ddl-fabric-alter-table` are adjacent entries,
not evidence that those families were implemented or tested here.

Deferred issue32 scope: platform profile/API design and rollout; remaining
RENAME/EXPLAIN/FROM-first/GROUP BY or ORDER BY ALL/hints/MERGE and
procedural/backup/Service Broker differences; full service/version matrices;
additional malformed placements and exhaustive grammar coverage. OPENJSON,
JSON function tails and VECTOR_SEARCH remain owned by their separate work.
Human design deliberation and independent correctness/testing/security/performance
review are mandatory; author rationale or automated checks are not approval.
Keep this PR draft pending those gates and adequate exact-head/current-base CI.

## 4. Required implementation gates

Every feature work item must pass:

1. reviewed grammar decision with explicit supported syntax and mapped AST,
   tokens, diagnostics, and fixtures;
2. positive, negative, boundary, recovery, UTF-8-span, and dialect cases;
3. exact token/trivia source reconstruction and parser progress invariant;
4. visitor coverage, generator coverage, parse-generate-parse semantic equality,
   and generation idempotence;
5. at least 10 reviewed corpus cases per syntax family, or a documented higher
   minimum where a family has more independent variants;
6. exact per-crate line/region/branch coverage reported, never weakened through
   broad exclusions; target 95% per maintained crate;
7. `cargo fmt --check`, strict Clippy, all-target tests, rustdoc warnings denied,
   corpus verification, Linux and Windows compilation/tests;
8. no undeclared unsafe code, dependency advisory, public-contract, denominator,
   or corpus regression.

Snapshots are never changed merely to improve coverage. New support requires the
grammar record, AST/fingerprint update, independently reviewed expectation,
matrix delta, and fixture evidence in one reviewed change.

## 5. Completion backlog and dependency graph

Each package below is finite. A package is complete only when its exit criterion
and matrix row are updated.

```text
P0 contracts/corpus/round-trip foundation
  |
  +--> P1 parser modularization and script framing
  |      |--> P2 query expression/query AST
  |      |--> P3 DML AST/parser
  |      |--> P4 procedural AST/parser
  |      |--> P5 DDL/security/utility parser
  |      +--> P6 recovery and diagnostics
  |
  +--> P7 corpus importer/profile/metrics
  |
  +--> P8 release/semver/CI/fuzz/perf

P2/P3/P4/P5 --frozen AST contract--> P9 generator workstreams
P2/P3/P4/P5/P9 ---------------------> P10 full fidelity/support declaration
```

| Priority | Work package | Dependency | Exit criterion |
| --- | --- | --- | --- |
| P0 | Semantic conformance + current-slice generator + injected-token validation | none | schema 4 hashes verify; current supported AST generates; complete-source token invariant rejects gaps |
| P1 | Parser module/dispatch refactor and script/batch framing | P0 | complete: parser modules are framing/select/expression/validation; batches/`GO`/repeat/empty/error recovery and public dispatch are frozen and tested |
| P2A | SELECT projections and table/query sources | P1 | complete: aliases, wildcard, joins, derived/query/function sources, hints, subqueries and corpus pass |
| P2B | Expression/predicate/type/function grammar | P1 | complete: expression family, precedence/associativity, calls/casts/predicates/`CASE` pass |
| P2C | CTE/window/group/set query grammar | P2A/P2B | complete: CTE, grouping, windows, set operations and nested queries pass |
| P3A | INSERT/VALUES/OUTPUT | P1/P2B | complete: insert forms, values, target/source/CTE/output, generation, shared EXECUTE grammar, and reviewed corpus cases pass (#6 evidence included in the P4 corpus) |
| P3B | UPDATE/DELETE/MERGE/OUTPUT | P1/P2B | complete: join/query targets, assignments, MERGE actions, hints, output, terminators, recovery and generation pass |
| P4A | Variables, assignments and control flow | P1/P2B | complete: declaration/set/select assignment, blocks, branches, loops, labels, visitor/generator and both profile corpora pass |
| P4B | TRY/CATCH, errors, transactions and dynamic execution | P4A | complete: transaction/savepoint, errors, shared standalone/INSERT EXEC, and deterministic recovery pass |
| P4C | Cursors and utility control constructs | P4A | complete: common cursor lifecycle/options and `WAITFOR`/return/print families pass; deferred forms are explicit and tested |
| P5A | Tables, schemas and database objects | P1/P2B | complete for declared schema/table/index/type/constraint slice; database DDL remains explicit unsupported |
| P5B | Views, sequences, synonyms and storage/query objects | P5A | complete for view/synonym/sequence definitions, option ordering, query bodies and version variants |
| P5C | Procedures, functions and triggers | P4A/P5A | complete for T-SQL parameter/return/body/options; CLR program bodies remain explicit unsupported |
| P5D | Security, principals and permissions | P5A | complete for declared principal/role/certificate/key and permission families |
| P5E | Bulk, XML/JSON/graph/temporal/spatial and utility statements | P1/P2B | complete: typed specialized AST, parser, generator, visitors, normalization, recovery, and corpus cover the declared SQL Server 2022/2025 families |
| P6 | Recovery protocol and diagnostic catalog | P1, then integrated with every P2-P5 | stable diagnostic registry, synchronization guarantees, no-progress tests and no overlapping primary spans |
| P7A | Corpus provenance/schema tooling | P0 | versioned SQL-only import validates hashes/review/paths and emits reviewed candidate metadata only |
| P7B | Feature/support matrix and conformance reports | P7A | every matrix row has denominator/tags/known exceptions/99% rule and denominator-regression gate |
| P7C | Snapshot normalizer completeness | each AST/diagnostic addition | every public node/semantic field and diagnostics represented; stale profiles fail closed |
| P8A | Fuzzing, recovery stress and sanitizers | P1/P6 | fixed smoke CI plus nightly targets for all stages, minimized crash regressions, bounded resource tests |
| P8B | Performance and platform/release gates | P1/P8A | fixed corpus throughput/RSS budgets, Linux/Windows stable, advisories and contract semver gates |
| P9A | Generator: query/expression | P2C | complete: all query AST serializes with structural round trip and idempotence |
| P9B | Generator: DML/procedural | P3/P4 | all DML/procedural AST serializes without omissions |
| P9C | Generator: DDL/security/utility | P5 | all remaining supported AST serializes without omissions |

Issue #27 expression inventory mapping:

- `expr-is-distinct-from`: typed predicate AST, visitor, fingerprint,
  precedence, generator, recovery, and round-trip evidence.
- `expr-json-text-extraction`: no SQL Server syntax basis was substantiated, so
  both `->` and `->>` remain explicit strict-profile rejections rather than
  self-validating AST operators; `JSON_VALUE`/`JSON_QUERY` remain the grounded
  expression surface.
- `expr-regexp-vector-2025`: version-gated scalar/vector calls with built-in
  argument contracts and table-valued regular-expression source coverage.
| P10 | Support declaration and end-to-end release | P2-P9 | every intended T-SQL family is implemented, explicitly out-of-scope, or version-gated; all matrix thresholds pass twice |

## 6. Parallel session decomposition

Use one writer for each shared contract at a time. Parser agents may own disjoint
grammar modules only after P1 freezes statement dispatch and AST ownership.

| Session | Exclusive files after handoff | Prerequisite and result |
| --- | --- | --- |
| Contract owner | `tsql-model/src/lib.rs`, `tsql-api/src/lib.rs` | approved node/diagnostic/trait ADR; downstream compile |
| Parser core | `tsql-engine/src/lib.rs`, `parser.rs`, `parser/{framing,select,expression,validation}.rs` | P1 complete; exposes no parser-private state through the facade |
| Query parser | query/expression modules and tests outside the shared dispatcher | frozen AST for P2; never edits other grammar families |
| DML parser | DML modules and tests | frozen DML AST and parser-core snapshot |
| Procedural parser | procedural modules and tests | frozen procedural AST and parser-core snapshot |
| DDL/security parser | DDL/security/utility modules and tests | frozen object AST and parser-core snapshot |
| Generator owner per family | one generator module and tests | frozen AST for that family |
| Fidelity owner | `tsql-differential/src/lib.rs`, fingerprint modules/tests | one fingerprint write; normalizer/semantic schema review |
| Corpus owner | `tsql-differential/src/corpus.rs`, manifests, SQL, snapshots | one corpus revision/change set; all review/hash invariants |
| CI/performance owner | workflows, scripts, benchmark files | no model/grammar edits; fixed report schemas |
| Integration owner | mechanical rebases and conflict checks only | cannot make grammar decisions |

Recommended concurrent lanes after P1:

1. query expression + generator,
2. DML + DML generator,
3. procedural + procedural generator,
4. DDL/security + DDL generator,
5. corpus/provenance expansion,
6. fuzz/performance/CI.

Parser lanes converge serially through the contract owner for enum/trait changes
and through parser-core for dispatch. Generator lanes start after the
corresponding AST contract is released.

### Shared-file bottlenecks

These paths must be declared in every session assignment:

- `crates/tsql-model/src/lib.rs`: every AST, span, dialect, token, diagnostic
  value addition.
- `crates/tsql-api/src/lib.rs`: visitor/trait/request/result changes and
  `walk_*` dispatch.
- `crates/tsql-engine/src/lib.rs`: public implementation exports and composition.
- `crates/tsql-engine/src/parser.rs` and `parser/{framing,select,expression,validation}.rs`:
  shared parser entrypoint, framing dispatch, synchronization, and validation.
- `crates/tsql-engine/src/generator.rs`: current generator dispatch until
  family-specific modules are introduced.
- `crates/tsql-facade/src/lib.rs`: re-exports, constructors, and stage wiring.
- `crates/tsql-differential/src/lib.rs`: normalized semantic schema and matching.
- `crates/tsql-differential/src/corpus.rs`: corpus/import schema and inventory.
- `conformance/manifest.json` and every fixture/snapshot index/hash: corpus
  metadata changes are one serialized revision.
- `Cargo.toml`, every crate manifest, and `Cargo.lock`: dependency or lint changes.
- `.github/workflows/tsql-parser.yml` and `scripts/coverage.py`: gate/report
  schema changes.
- `README.md` and this `PLAN.md`: support claims and public instructions.
- `.gitattributes` and `.gitignore`: fixture line-ending and generated-output
  policy.

Before parallel work merges, run a conflict check for enum variants, node IDs,
diagnostic codes, keywords, dialect flags, profile IDs, corpus IDs, and
fixture/snapshot paths.

## 7. Corpus, normalization, and provenance

The only public compatibility input is committed SQL plus normalized reviewed
JSON. Each fixture records provenance class, dialect/profile, corpus/source
hashes, expected acceptance, and license/privacy/IP review state. Frozen
snapshots additionally record schema/profile, exact semantic AST, exact tokens
and trivia, diagnostics and spans, canonical observation hash, normalizer
revision, generation timestamp, and approval.

Corpus buckets are fixed:

- hand-authored boundary/regression;
- documented public-reference-derived originals;
- reviewed minimized compatibility mismatches;
- approved external SQL-only imports;
- adversarial Unicode, comment, delimiter, depth, and malformed recovery.

No submitted file may contain implementation code/output, external test/class
names, raw logs, customer/private data, credentials, absolute paths, or private
project references. Export tooling remains outside this repository and submits
SQL, neutral identity, dialect/profile/corpus metadata, hash, provenance
classification, and review records only. A reviewer independently authors Rust
expectations from grammar decisions or an approved normalized contract.

Missing, malformed, stale, unapproved, duplicate, path-escaping, or hash-drifted
data fails closed. Regeneration is never a public-CI escape hatch.

## 8. Coverage and validation

Every push and pull request also runs the `sqlserver-oracle` CI job against
pinned SQL Server 2022 and 2025 containers and SqlScriptDOM (constraint 6). It
fails when the parser, ScriptDom and SQL Server verdicts for any conformance
fixture are not all equal unless a reviewed entry in
`conformance/divergences.json` records the exact expected facts (constraint 6a).

The reproducible coverage path is:

```bash
rustup toolchain install nightly --component llvm-tools-preview
cargo install cargo-llvm-cov --locked
python3 scripts/coverage.py
```

`coverage.py` runs all workspace targets/features and emits exact JSON, LCOV,
and Markdown per-crate line/region/branch counts. Inline test code remains in
its measured source file; only explicit integration-test trees and
`*_tests.rs`/`parser_tests.rs` are classified as test-only. No production
directory is broadly excluded. `tsql-fuzz` remains measured and reported as the
experimental release fuzz/metrics driver, but the 95% target applies to the
seven maintained parser/API/engine/differential/model/CLI surfaces listed in
the coverage report.

The 95% threshold remains report-only until every maintained crate is at or
above target for two validated revisions; then CI uses
`coverage.py --enforce --target 95`. A below-target revision must name the exact
gap, behavior uncovered, next cases, and any blocker. Coverage exclusions for
generated or genuinely untestable files require file-specific rationale, owner,
reassessment date, and report visibility.

### Current specialized profile baseline

The nightly LLVM measurement for `parser-specialized-v1` is reported without
exclusions. The maintained surfaces meet 95% on all reported dimensions, and
coverage remains intentionally report-only:

| Crate | Lines | Regions | Branches | Immediate gap |
| --- | ---: | ---: | ---: | --- |
| `tsql-api` | 98.29% (1319/1342) | 97.75% (1479/1513) | 95.00% (152/160) | no target gap |
| `tsql-differential` | 97.11% (1914/1971) | 96.41% (1505/1561) | 96.15% (100/104) | no target gap |
| `tsql-engine` | 97.96% (7475/7631) | 95.10% (7601/7993) | 95.46% (2482/2600) | no target gap |
| `tsql-facade` | 100.00% (179/179) | 100.00% (173/173) | N/A | no target gap |
| `tsql-lexer` | 99.48% (573/576) | 99.35% (608/612) | 97.62% (123/126) | no target gap |
| `tsql-model` | 98.64% (291/295) | 98.60% (281/285) | 100.00% (2/2) | no target gap |
| `tsql-parser-cli` | 98.10% (206/210) | 96.68% (233/241) | 100.00% (16/16) | no target gap |

The differential/CLI and query grammar hardening paths are complete without
exclusions. Nightly randomized fuzz and RSS accounting remain separately
tracked in #11.

Required full validation:

```bash
cargo check --workspace --all-targets --all-features
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-targets --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps
cargo run -p tsql-parser-cli -- verify conformance/manifest.json
python3 scripts/coverage.py
```
