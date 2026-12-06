# T-SQL parser workspace

This workspace is the original, contract-first bootstrap for a T-SQL lexer/parser.
It includes an original, handwritten source-safe lexer and dependency injection
for every stage. The default engine composes the concrete lexer with a Pratt
parser that handles the complete query/expression slice:

- number, string, and `NULL` literals;
- identifiers and multipart name references;
- variables, wildcards, unary operators, bitwise/arithmetic/comparison/logical
  operators, JSON extraction operators, and parenthesized expressions;
- function calls, `CASE`, `CAST`/`CONVERT`, predicates (`IS`, `IN`, `BETWEEN`,
  `LIKE`, `EXISTS`), collation/time-zone operations, and scalar/derived
  subqueries;
- window functions with partitioning, ordering, and frame clauses; and
- CTEs, `SELECT` modifiers and aliases, `INTO`, named/derived/function sources,
  joins, `APPLY`, `PIVOT`/`UNPIVOT`, grouping, set operators, ordering,
  `OFFSET`/`FETCH`, `FOR`, and `OPTION`.
- `INSERT` targets and optional column lists, `TOP`, CTEs, single/multi-row
  `VALUES`, `DEFAULT VALUES`, SELECT and EXEC sources, `OUTPUT`/`OUTPUT INTO`,
  and statement-level `OPTION`.
- `UPDATE` and `DELETE` targets, aliases and table hints, `TOP`, CTEs, joins and
  derived/function query sources, UPDATE assignments (including compound forms
  and `DEFAULT`), `OUTPUT`/`OUTPUT INTO`, `WHERE`, and statement-level `OPTION`.
- `MERGE` targets and named, joined, SELECT, function, or `VALUES` sources,
  conditional `WHEN MATCHED`, `WHEN NOT MATCHED [BY TARGET]`, and
  `WHEN NOT MATCHED BY SOURCE` clauses, supported UPDATE/INSERT/DELETE actions,
  OUTPUT, query options, and required statement terminators.
- Procedural variables, `DECLARE`, compound `SET`, `SELECT` assignment, `PRINT`,
  `RETURN`, `BEGIN`/`END`, `IF`/`ELSE`, `WHILE`, `BREAK`, `CONTINUE`,
  `TRY`/`CATCH`, `THROW`, `RAISERROR`, transactions/savepoints, `WAITFOR` delay
  or time, labels, `GOTO`, standalone/dynamic/positional/named/OUTPUT `EXECUTE`,
  INSERT/EXEC interaction, and common cursor declaration/lifecycle/fetch forms.
- `CREATE`/`ALTER`/`DROP` for schemas, tables, columns, constraints, indexes,
  views, synonyms, sequences, procedures, functions, triggers, and user-defined
  types; table options, inline/table constraints, identity/default/computed and
  temporal columns, schema transfer, index/filter/include/rebuild options, and
  query/procedural object bodies.
- Principals and security objects (roles, application roles, users, logins,
  certificates, symmetric/asymmetric keys), role membership, and
  `GRANT`/`DENY`/`REVOKE` permissions with object classes, column permissions,
  grant options, cascades, and `AS` principals.
- Compound and platform types, including XML schema collections, spatial,
  `hierarchyid`, native JSON and `vector` on SQL Server 2025, plus graph node,
  edge, `$node_id`/`$edge_id`, edge constraints, and `MATCH` expressions.
- JSON/XML rowsets (`OPENJSON`, `OPENXML`, and `OPENROWSET(BULK)`), including
  `WITH` column schemas and path/`AS JSON` mapping.
- `BULK INSERT`, database/log backup and restore, database/session statements,
  external data-source/file-format/table and credential objects, DBCC/system,
  and the declared trigger/maintenance utility commands.

The public `parser-specialized-v1` profile builds on
`parser-ddl-security-v1`, `parser-procedural-v1`, and handles multiple script
batches, explicit semicolon/empty boundaries, and line-leading case-insensitive
`GO` separators. `GO` accepts an optional positive decimal repeat count; `GO` in
comments, strings, identifiers, or non-leading line positions is ordinary input.
Malformed supported framing produces ordered diagnostics and recoverable error
nodes, while unsupported statement families fail explicitly. WAITFOR/RECEIVE,
cursor `CURRENT OF` DML targets, distributed
transaction modifiers, and transaction `WITH MARK` options remain explicit
unsupported errors rather than fabricated AST nodes. Standalone EXEC supports
stored procedure names, dynamic strings/variables, optional return status,
positional and named arguments, DEFAULT, and OUTPUT. INSERT/EXEC reuses the same
AST and parser path. Specialized commands use typed, span-owning utility ASTs;
malformed recognized commands recover to `Error` statements with ordered
diagnostics. CLR/assembly DDL and Azure/Fabric/Synapse-only extensions remain
explicitly unsupported. Native `JSON` and `VECTOR` column types are accepted only
in the SQL Server 2025 profile.

Syntax outside that slice returns an explicit unsupported error or a deterministic
recovery diagnostic; it is never represented by a fabricated `Unknown` node.
The handwritten generator emits this same current AST slice and the facade
exposes parse and generation through replaceable public stages.

## Layout

- `tsql-model`: value contracts for sources, spans, tokens/trivia, diagnostics,
  dialects, and the frozen batch-first AST;
- `tsql-api`: lexer, parser, generator, and visitor interfaces;
- `tsql-lexer`: default UTF-8-safe lexer with exact source and trivia retention;
- `tsql-engine`: plugin composition, explicit unsupported implementations, and
  modular framing, statement, expression, validation, and generation modules;
- `tsql-facade`: stable public facade and re-exports;
- `tsql-differential`: normalized, versioned compatibility-snapshot contracts;
- `tsql-parser-cli`: parse, generation, and reviewed-corpus commands.

See [PLAN.md](PLAN.md) for the measured support matrix, finite completion
backlog, dependency graph, parallel-session boundaries, provenance policy, and
gates.

## Validate

```bash
cargo check --workspace --all-targets --all-features
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-targets --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps
```

Measure source coverage with [cargo-llvm-cov](https://crates.io/crates/cargo-llvm-cov):

```bash
rustup toolchain install nightly --component llvm-tools-preview
cargo install cargo-llvm-cov --locked
python3 scripts/coverage.py
# Once all maintained crates are at the target:
python3 scripts/coverage.py --enforce --target 95
```

Coverage intentionally uses nightly LLVM branch instrumentation; the ordinary
build, lint, and test gates remain on stable. The report is written to
`target/coverage/coverage-summary.md` with exact per-crate line,
region, and branch counts. Integration-test files and `*_tests.rs` are explicitly
classified as test-only; generated and intentionally untestable production files
are reported separately. No production directory is broadly ignored.

Run the parser smoke flow from this workspace:

```bash
cargo run -p tsql-parser-cli -- "SELECT 1;"
cargo run -p tsql-parser-cli -- generate "SELECT (1 + 2) * 3;"
cargo run -p tsql-parser-cli -- parse $'SELECT 1;\nGO 2\nSELECT 2;'
```

The parse and generation commands exit successfully for the batch/query slice.
Syntax outside the profile still returns an explicit unsupported error;
consumers can use `TsqlParser::with_plugins` or `with_stages` to replace the
lexer, parser, and generator.

Verify the committed, reviewed corpus independently of parser plugins:

```bash
cargo run -p tsql-parser-cli -- verify conformance/manifest.json
```

The complete parser corpus loader is deterministic and fails closed on malformed or unknown JSON,
unsafe paths, schema/profile mismatches, duplicate cases, source or observation
hash drift, and missing license/privacy/IP approval. Each manifest identifies
the original or approved provenance class, dialect, expected acceptance, content
hash, and frozen normalized snapshot. The committed SQL and JSON files are the
only public CI inputs; no external implementation, source tree, service, tool,
credential, or runtime is required by this harness. The current corpus contains
71 reviewed fixtures, including 18 original procedural fixtures, 9 focused
DDL/security fixtures, and 10 specialized-syntax fixtures split across SQL
Server 2022 and 2025 profiles. Ten reviewed cases independently exercise
standalone, dynamic, linked-server, parameter, return-status, INSERT/EXEC, and
malformed EXECUTE forms. Corpus files are forced to
LF by `.gitattributes` so byte spans and hashes are stable across checkouts.

Library consumers can implement `Subject` for normalized parser comparisons or
`FixtureImporter` for reviewed SQL-only package producers. Both boundaries
operate on public Rust values and files only. `RoundTripSubject` defines AST round-trip, diagnostic-equivalence, and
formatting-idempotence. The default implementation now supports generation for
the current AST slice and rejects every unsupported AST shape explicitly.
