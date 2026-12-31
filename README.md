# T-SQL parser workspace

This workspace is the original, contract-first bootstrap for a T-SQL
lexer/parser. It includes an original, handwritten source-safe lexer and
dependency injection for every stage. **The declared implementation slice is
not a complete T-SQL grammar.** The default engine composes the concrete lexer
with a Pratt parser for the following reviewed, bounded profile:

- number, string, and `NULL` literals;
- identifiers and multipart name references;
- variables, wildcards, unary operators, bitwise/arithmetic/comparison/logical
  operators, and parenthesized expressions; JSON arrow tokens are recognized
  lexically so the strict SQL Server profile can reject them explicitly;
- function calls, `CASE`, `CAST`/`CONVERT`, predicates (`IS`, `IN`, `BETWEEN`,
  `IS [NOT] DISTINCT FROM`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`), collation/time-zone
  operations, and scalar/derived subqueries. SQL Server 2025 additionally
  enables version-gated regular-expression and vector scalar functions;
- window functions with partitioning, ordering, and frame clauses; and
- CTEs, `SELECT` modifiers and aliases, `INTO`, named/derived/function sources,
  SQL Server 2025 `VECTOR_SEARCH` sources with named operands and legacy
  `TOP_N`, joins, `APPLY`, `PIVOT`/`UNPIVOT`, grouping, set operators, ordering,
  `OFFSET`/`FETCH`, `FOR`, and `OPTION`. `SELECT TOP ... WITH APPROXIMATE`,
  `VECTOR_SEARCH`, and its `WITH (FORCE_ANN_ONLY)` hint are version-gated SQL
  Server 2025 syntax; 2022 rejects them (ScriptDom TSql160 and SQL Server 2022
  agree). Operands follow ScriptDom 180.154.0: `TABLE` is a one-to-four-part
  name (empty parts such as `..items` allowed, optional hints before the alias),
  a variable, or a function call; `COLUMN` is a one-to-four-part
  name; `SIMILAR_TO` is any scalar expression except a bare subquery (including
  `AI_GENERATE_EMBEDDINGS(x USE MODEL m [PARAMETERS (p)])`); and
  `TOP_N` is an unsigned integer literal up to 2147483647 (zero allowed), a
  variable, or a column reference. SQL Server 2025 build 17.0.5075.4 is
  stricter in several places; each difference is recorded in
  `conformance/divergences.json`. Index availability and runtime type/index
  constraints are not parser validations, as described in the
  [VECTOR_SEARCH argument contract](https://learn.microsoft.com/en-us/sql/t-sql/functions/vector-search-transact-sql?view=sql-server-ver17#arguments).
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
  temporal columns, schema transfer, index/filter/include/rebuild options,
  SQL Server 2022/2025 `ALTER INDEX ... SET (...)` options, and query/procedural
  object bodies. `ALTER INDEX` requires an operation. One shared whitelist
  (`IndexOptionKind`) decides which options each operation accepts and how their
  values are checked, matching ScriptDom: SET takes the five ON/OFF options,
  `COMPRESSION_DELAY` (optional `MINUTE`/`MINUTES`), and `IGNORE_DUP_KEY`;
  REBUILD takes the ON/OFF, `FILLFACTOR`, `MAXDOP`, `MAX_DURATION`, `ONLINE`
  (with `WAIT_AT_LOW_PRIORITY`), `DATA_COMPRESSION`, and `XML_COMPRESSION`
  options (only the partition-capable subset after `PARTITION = n`); REORGANIZE
  takes `LOB_COMPACTION` and `COMPRESS_ALL_ROW_GROUPS`; RESUME takes `MAXDOP`,
  `MAX_DURATION`, and `WAIT_AT_LOW_PRIORITY`; DISABLE, PAUSE, and ABORT take no
  options. Options outside the operation's list (such as `COMPRESSION_DELAY` in
  REBUILD) are rejected at the option name. Schema/index-type applicability is
  not checked, and SET cannot be combined with REBUILD, WITH, INCLUDE, or WHERE.
- Principals and security objects (roles, application roles, users, logins,
  certificates, symmetric/asymmetric keys), role membership, and
  `GRANT`/`DENY`/`REVOKE` permissions with object classes, column permissions,
  grant options, cascades, and `AS` principals.
- Compound and platform types, including XML schema collections, spatial,
  `hierarchyid`, native JSON and `vector` on SQL Server 2025, plus graph node,
  edge, `$node_id`/`$edge_id`, edge constraints, and `MATCH` expressions.
- Typed `OPENJSON` rowsets (JSON input and optional path arguments, optional
  `WITH` column definitions with optional `COLLATE`, literal column paths,
  `AS JSON`, and aliases) in both SQL Server profiles, following ScriptDom's
  syntactic grammar (type checks such as `AS JSON` requiring `nvarchar(max)`
  are semantic and not parser diagnostics); `OPENXML` and `OPENROWSET(BULK)` stay token-framed
  examples whose complete `WITH`, path, directive, and embedded-language
  grammar remains a traced gap;
- token-framed command-family examples for `BULK INSERT`, database/log backup
  and restore, database/session statements, external objects, DBCC/system, and
  trigger/maintenance utilities; these are not claimed as complete grammars.

The public `parser-specialized-v1` profile builds on
`parser-ddl-security-v1`, `parser-procedural-v1`, and handles multiple script
batches, explicit semicolon/empty boundaries, and line-leading case-insensitive
`GO` separators. `GO` accepts an optional positive decimal repeat count; `GO` in
comments, strings, identifiers, or non-leading line positions is ordinary input.
Malformed supported framing produces ordered diagnostics and recoverable error
nodes, while unsupported statement families fail explicitly. Transactions support
`BEGIN [DISTRIBUTED] TRAN[SACTION] [name | @var] [WITH MARK [string | @var]]`,
and `COMMIT`/`ROLLBACK`/`SAVE` with an optional name (required for `SAVE`). Names
follow `ScriptDom`: any non-reserved word, and `ENABLE`/`DISABLE TRIGGER` or
`THROW` on the next statement ends a bare transaction statement. `COMMIT [TRAN[SACTION] [name | @var]] WITH (DELAYED_DURABILITY = ON | OFF)` is typed. Runtime transaction semantics are not
validated. Isolation-level SET, WAITFOR/RECEIVE, and cursor `CURRENT OF`
DML targets remain outside this tranche. Standalone EXEC supports
stored procedure names, dynamic strings/variables, optional return status,
positional and named arguments, DEFAULT, and OUTPUT. INSERT/EXEC reuses the same
AST and parser path. Specialized commands use span-owning token containers with
command-family validation, not complete command grammars;
malformed recognized commands recover to `Error` statements with ordered
diagnostics. `USE` and `TRUNCATE TABLE` have grammar-aware typed command nodes;
`TRUNCATE TABLE ... WITH (PARTITIONS (number [TO number], ...))` is parsed into
typed partition ranges (matching ScriptDom and SQL Server). A
`SpecializedStatement` holds a mutually exclusive `SpecializedBody`
(`Tokens`, `Use`, or `TruncateTable`) and derives its `kind()` from it, so a
typed command can never also carry opaque tokens or a conflicting family.
CLR/assembly DDL and
Azure/Fabric/Synapse-only extensions remain explicitly unsupported. Native
`JSON` and `VECTOR` column types are accepted only in the SQL Server 2025
profile. Specialized object names accept nonreserved words even when the lexer
classifies them as keywords (for example `TIME` and `OFFSET`); reserved words
must be delimited.

`JSON_ARRAY` and `JSON_OBJECT` use typed constructor expressions in both
profiles. Their optional null clauses preserve omission separately from an
explicit clause (the SQL defaults are `ABSENT ON NULL` for arrays and
`NULL ON NULL` for objects). `RETURNING JSON` is limited to SQL Server 2025.
JSON aggregate and other function-internal tails remain outside this slice.

Syntax outside that slice returns an explicit unsupported error or a deterministic
recovery diagnostic; it is never represented by a fabricated `Unknown` node.
In particular, successful tokenization or AST round trips for specialized
commands do not establish fidelity to their Microsoft grammar.
The handwritten generator emits this same current AST slice and the facade
exposes parse and generation through replaceable public stages.

The `OPENJSON` rowset syntax is separate from `FOR JSON` query output. The
broader proposed `json-openjson-for` catalog entry is tracked for later
integration in [PR #33](https://github.com/mssql-connectors/tsql-parser-rs/pull/33);
this bounded rowset implementation does not cover that entry as a whole.
Syntax references: [Microsoft Learn, SQL Server 2022](https://learn.microsoft.com/en-us/sql/t-sql/functions/openjson-transact-sql?view=sql-server-ver16)
and [Microsoft Learn, SQL Server 2025](https://learn.microsoft.com/en-us/sql/t-sql/functions/openjson-transact-sql?view=sql-server-ver17).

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

## Rust quick start

The stable application entry point is the `tsql-parser` crate. It composes the
default lexer, parser, and generator while re-exporting the public model,
visitor, and replaceable-stage contracts:

```rust
use tsql_parser::{
    walk_script, AstVisitor, Dialect, Source, SqlServerVersion, Statement, TsqlParser,
};

#[derive(Default)]
struct Statements(usize);

impl AstVisitor for Statements {
    fn visit_statement(&mut self, _: &Statement) {
        self.0 += 1;
    }
}

fn main() -> Result<(), tsql_parser::EngineError> {
    let source = Source::new("quick-start", "query.sql", "SELECT 1;");
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let parser = TsqlParser::default();
    let parsed = parser.parse(&source, &dialect)?;

    assert!(parsed.diagnostics.is_empty());
    let mut visitor = Statements::default();
    walk_script(&mut visitor, &parsed.script);
    assert_eq!(visitor.0, 2); // SELECT and its explicit semicolon boundary

    let generated = parser.generate(&parsed.script, &dialect)?;
    assert_eq!(generated, "SELECT 1;");
    Ok(())
}
```

`parse` separates two outcomes. Recoverable malformed input returns a
`ParseOutput` containing an AST and ordered diagnostics; stage/infrastructure
errors and explicit unsupported behavior return `EngineError`. Inspect
`diagnostics` before treating a recovered AST as valid. Source spans are
half-open UTF-8 byte offsets, while lexer tokens retain exact spelling and all
leading whitespace/comments.

Expression nesting is not limited to SQL Server's thresholds. Live SQL Server
2022 and 2025 reject parentheses beyond 1015 levels, function calls beyond 1013,
`CAST` beyond 1011, `NOT` beyond 1006, scalar subqueries beyond 168 and
`EXISTS` beyond 83 (error 191), `CASE` (including `IIF`, `CHOOSE`, `COALESCE`)
beyond 10 (error 125), and operator chains beyond about 27,000 when only parsed
(about 3,000 when compiled; error 8631).
Microsoft `ScriptDom` enforces none of these (it only overflows its own stack,
near 12,000 parentheses, 3,262 function calls, 1,884 subqueries and 74,676
operators on an 8 MB stack), so where it disagrees with SQL Server the parser
follows `ScriptDom` and the four differences are pinned in
`conformance/divergences.json`. Limits were measured on SQL Server 2022
(`16.0.4335.5`, RTM-CU28-GDR) and 2025 (`17.0.5075.4`, RTM-CU11-GDR) images
(`2022-latest`/`2025-latest`, re-queried with `SELECT @@VERSION`), with
`ScriptDom` 180.154.0 (`TSql160Parser`, `TSql170Parser`).

The parser accepts up to 4096 recursive expression parses beyond the initial
call, up to 1024 nested subqueries (scalar, `EXISTS`, `IN`), and operator
chains of any length. Deeper input returns `EngineError::InvalidInput` with the
current byte position instead of a partial AST. These are resource ceilings
above every SQL Server threshold, not language rules.

Stack safety does not depend on the caller's stack size. Left-nested operator
sequences are built, dropped, compared, walked and generated iteratively;
`Drop` for `Expression` uses an explicit work stack, `walk_script` uses an
explicit stack for expressions, and binary chains are rendered without
recursion. Remaining recursion (parsing, `Clone`, `PartialEq`, validation and
rendering of other nested constructs) goes through `tsql_model::stack::guarded`,
which continues on one scoped 32 MiB thread when the current stack segment is
nearly spent, so at most a handful of threads exist at once rather than one per
few levels. Subquery nesting is bounded at 1024 because visitors cannot move
across threads. `Debug` formatting and the differential fingerprint of very
deep trees are still recursive. The child-process matrix in
`crates/tsql-engine/tests/expression_depth.rs` runs parse, visit, clone, compare,
generate, reparse and drop on a 2 MiB thread, in debug and release, on both
dialects, at and beyond each ceiling, with 100,000-operator chains.

For source-preserving lexical access, call `TsqlLexer::lex`; for a custom
pipeline, use `TsqlParser::with_plugins` or `with_stages`. The
[runnable facade example](crates/tsql-facade/examples/public_api.rs) demonstrates
tokenization, parsing, diagnostics, AST visitation, stage injection, generation,
and an idempotent round trip.

Generated rustdoc is the authoritative API guide. Build it locally with:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps
```

Crate guides: [facade](crates/tsql-facade/src/lib.rs),
[contracts](crates/tsql-api/src/lib.rs), [lexer](crates/tsql-lexer/src/lib.rs),
[engine](crates/tsql-engine/src/lib.rs), [AST model](crates/tsql-model/src/lib.rs),
[differential/conformance](crates/tsql-differential/src/lib.rs), and
[fuzz support](crates/tsql-fuzz/src/lib.rs). Dialect and syntax scope is defined
by the [measured support matrix](PLAN.md#3-measured-support-matrix); existing
variants are not claims that a complete SQL Server grammar is supported.

See [PLAN.md](PLAN.md) for the measured support matrix, finite completion
backlog, dependency graph, parallel-session boundaries, provenance policy, and
gates.

## Syntax fidelity inventory

The [reviewed syntax inventory](inventory/README.md) is independently grounded
in official Microsoft Learn references rather than the parser's AST variants.
Its committed machine-readable [entries](inventory/entries.json),
[schema](inventory/schema.json), and [coverage matrix](inventory/report.md)
record 84 bounded family/production units. For SQL Server 2022, 39 are covered,
31 are explicit unsupported gaps, 14 are out of scope, and 26 applicable gaps
remain untested. SQL Server 2025 currently has 39 covered, 34 unsupported, 11
out of scope, and 29 untested. Azure SQL, Synapse, and Fabric are separately
inventoried and out of the implementation scope. These counts are not a claim
that all T-SQL syntax or clause combinations are implemented.

Validate the committed, offline metadata with:

```bash
python scripts/inventory.py validate
```

The inventory guide documents the manual Microsoft Learn refresh/review command
and the no-scraping CI policy. Parser-gap issues are linked from every
`unsupported-gap` entry.

## Validate

Rust 1.88 or newer is required by `sha2` 0.11.3. The workspace remains on
Rust edition 2021; its hashing dependencies use edition 2024. This dependency
upgrade raises the workspace's previous Rust 1.75 minimum.

Agent contributors and reviewers must follow [AGENTS.md](AGENTS.md) for
authorization, issue labels, design-first review, validation safety, and merge
gates. The proposed author-agent dispatcher is not enabled by those instructions.

```bash
cargo check --workspace --all-targets --all-features
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-targets --all-features
cargo test --workspace --doc --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps
```

Local release-readiness dry run (no publishing): see [RELEASING.md](RELEASING.md).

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
are reported separately. Inline `#[cfg(test)]` modules remain in their measured
source files. The experimental
`tsql-fuzz` release driver remains visible in the report, while the 95% target
applies to the seven maintained parser/API/engine/differential/model/CLI crates.
No production directory is broadly ignored.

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

`GO` framing is a client-utility convention, not a T-SQL statement sent to
SQL Server; see [Microsoft's GO reference](https://learn.microsoft.com/en-us/sql/t-sql/language-elements/sql-server-utilities-statements-go?view=sql-server-ver17).
The default parser recognizes line-leading `GO` after ASCII whitespace and
stores, rather than executes or expands, an optional positive `u32` repeat
count. It accepts same-line trailing comments, including nested block comments
that close on that line. A block comment before `GO` on the same line is not
recognized as a separator; comments between `GO` and its count and block
comments extending past the line are rejected as invalid repeat tails. These
are current parser profile limitations, not claims about every SQL utility.
Identifier, literal, delimiter, and other lexical inventory gaps remain outside
this bounded framing coverage.

Verify the committed, reviewed corpus independently of parser plugins:

```bash
cargo run -p tsql-parser-cli -- verify conformance/manifest.json
python scripts/inventory.py validate
```

The complete parser corpus loader is deterministic and fails closed on malformed or unknown JSON,
unsafe paths, schema/profile mismatches, duplicate cases, source or observation
hash drift, and missing license/privacy/IP approval. Each manifest identifies
the original or approved provenance class, dialect, expected acceptance, content
hash, and frozen normalized snapshot. The committed SQL and JSON files are the
only public CI inputs; no external implementation, source tree, service, tool,
credential, or runtime is required by this harness. The separate CI-only SQL
Server oracle job (below) reads the same SQL files but is not part of the
library, its tests, or this corpus verification. The current corpus contains
107 reviewed fixtures, including 17 `VECTOR_SEARCH` fixtures, 20 original procedural fixtures, 12 focused
DDL/security fixtures, 2 transaction-form fixtures (accepted and malformed), 4 `ALTER INDEX` option fixtures (accepted and malformed,
for `SET` and for `REBUILD`/`REORGANIZE`/`RESUME`), 13 specialized-syntax
fixtures, and 4 `OPENJSON` fixtures split across SQL Server 2022 and 2025 profiles. Ten reviewed cases
independently exercise
standalone, dynamic, linked-server, parameter, return-status, INSERT/EXEC, and
malformed EXECUTE forms. Corpus files are forced to
LF by `.gitattributes` so byte spans and hashes are stable across checkouts.

### Issue 30: conversation timer evidence

This tranche implements typed `BEGIN CONVERSATION TIMER (handle) TIMEOUT = timeout`
for the existing `sqlserver-2022` and `sqlserver-2025` API profiles. Following
ScriptDom, both operands are general scalar expressions (`Expression` fields):
variables, literals, `NULL`, signed and arithmetic expressions, functions,
`CASE`, and subqueries are all accepted, and predicates such as `1 = 1` are
rejected. Narrower operand types were rejected as a design: ScriptDom 18.0.154.0
and SQL Server 2022/2025 both accept `TIMEOUT = 1 + 1`, `TIMEOUT = -5`, `NULL`,
numeric handles, and function calls, so restricting operands would reject valid
T-SQL. Malformed timer input produces diagnostics and `Statement::Error`, never
a successful generic block or opaque broker statement.

Independent references, retrieved 2026-12-09:

- [Microsoft Learn timer reference](https://learn.microsoft.com/en-us/sql/t-sql/statements/begin-conversation-timer-transact-sql?view=sql-server-ver17)
  ([official Markdown source](https://github.com/MicrosoftDocs/sql-docs/blob/live/docs/t-sql/statements/begin-conversation-timer-transact-sql.md)):
  required parentheses and `TIMEOUT =`, optional semicolon, variable-handle/
  integer-timeout example, `uniqueidentifier` handle requirement, seconds.
- Official ScriptDom
  [SQL Server 2022 grammar](https://github.com/microsoft/SqlScriptDOM/blob/main/SqlScriptDom/Parser/TSql/TSql160.g#L25660-L25675)
  and [SQL Server 2025 grammar](https://github.com/microsoft/SqlScriptDOM/blob/main/SqlScriptDom/Parser/TSql/TSql170.g#L26368-L26383)
  both use `expression` for **both** operands, which this parser follows. No
  numeric range or runtime type limit is imposed here. SQL Server additionally
  rejects column-reference handles (error 128) and subquery operands (error
  1046) that ScriptDom accepts; these are registered in
  `conformance/divergences.json`.
- The reference's
  [applicability include](https://github.com/MicrosoftDocs/sql-docs/blob/live/docs/includes/applies-to-version/sql-asdbmi.md)
  lists SQL Server and **Azure SQL Managed Instance**. This does not add a
  Managed Instance API profile, imply Azure SQL Database support, or establish
  Azure Synapse/Fabric support. Those profiles remain outside this tranche.

The independent inline conformance fixture
`conversation_timer_independent_conformance_fixture` in
[`procedural_grammar.rs`](crates/tsql-engine/tests/procedural_grammar.rs) uses the
documented two-minute example with hand-written expected typed operands,
fingerprint, and exact byte spans, not a parser-generated snapshot.
`conversation_timer_acceptance_in_both_profiles`,
`conversation_timer_operands_spans_generation_and_traversal`,
`conversation_timer_recovery_preserves_following_select`,
`conversation_timer_malformed_and_unsupported_forms_recover_at_boundaries`,
`conversation_timer_unclosed_case_preserves_following_else`, and
`conversation_timer_begin_dispatch_regressions` cover canonical generation,
visitor/fingerprint retention, expression operands, missing clauses, trailing
tokens, SELECT/GO/END/ELSE recovery, and block/transaction/TRY dispatch in both
profiles. Run all seven with:

```bash
cargo test -p tsql-engine --test procedural_grammar conversation_timer
```

Isolated Linux validation on 2026-12-09: all seven timer tests passed in both
profiles (19 tests in the complete procedural integration file). Before the
implementation, the acceptance and SELECT-recovery tests both failed; the CLI
reported recovery plus `expected END` for the documented timer form. Review
also reproduced and fixed dispatch stealing a `conversation:` label and recovery
confusing CASE delimiters with enclosing block/branch delimiters. The recovery
matrix includes nested CASE/subqueries with table hints, unclosed CASE before
ELSE, and unclosed operand parentheses. The existing deterministic fuzz smoke
also passed with valid and unsupported-CASE timer seeds: seed `322323232`,
500 iterations, 2,023 mutations (4,096-byte input cap).

These are syntax-only checks, not SQL Server execution evidence. Handle
conversion, timeout runtime range/type interpretation, conversation existence,
database state, permissions, and the documented user-defined-function prohibition
are not validated by this parser. A syntactically accepted operand does not
promise a runnable timer.

Design: a dedicated `BeginConversationTimerStatement` retains handle, timeout,
and span. Existing transaction, WAITFOR, block, and specialized-token nodes do
not express this statement faithfully. Existing variable/literal models are
reused. Dispatch selects `BEGIN CONVERSATION` only after transaction and TRY
checks; local recovery preserves following statements and enclosing delimiters
without changing global synchronization. Operands reuse the scalar-expression parser; an operand that
fails to parse is rescanned by timer-specific recovery so a following statement
survives. The new public statement
and fingerprint variants require exhaustive downstream matches to be updated;
existing variants and corpus schema are unchanged. Parsing/generation/recovery
are linear in consumed input/operand text, with constant nesting depth in this
timer path, no new dependencies, SQL execution, or external access.

Inventory compatibility: [PR #33](https://github.com/mssql-connectors/tsql-parser-rs/pull/33)
owns the unmerged inventory schema/tooling. This evidence maps **only the timer
subset** to its `broker-dialog` entry; that aggregate entry is **not covered**.
After #33 merges, its inventory can link these test IDs and this addendum while
retaining unresolved dialog/end-conversation gaps.
Nothing here imports or modifies #33. [Issue #30](https://github.com/mssql-connectors/tsql-parser-rs/issues/30)
remains open: BEGIN DIALOG/END CONVERSATION, SEND, RECEIVE/WAITFOR RECEIVE,
GET CONVERSATION GROUP, CREATE/ALTER/DROP broker objects, message types,
contracts/services, routes/remote bindings, and global platform-profile changes
are deferred and unverified by this tranche. Generic recovery or existing
token-framed syntax is not evidence that any of those entries is covered.

Library consumers can implement `Subject` for normalized parser comparisons or
`FixtureImporter` for reviewed SQL-only package producers. Both boundaries
operate on public Rust values and files only. `RoundTripSubject` defines AST round-trip, diagnostic-equivalence, and
formatting-idempotence. The default implementation now supports generation for
the current AST slice and rejects every unsupported AST shape explicitly.

## SQL Server and ScriptDom oracles (CI only)

The `sqlserver-oracle` job in `.github/workflows/tsql-parser.yml` runs on every
push and pull request for SQL Server 2022 and 2025 and uses two oracles:

- **Microsoft SqlScriptDOM** (`tools/scriptdom-oracle`, a small .NET 8 console
  tool; NuGet `Microsoft.SqlServer.TransactSql.ScriptDom` pinned to an exact
  version with a committed `packages.lock.json`, restored in locked mode).
  `TSql160Parser` handles 2022 and `TSql170Parser` handles 2025. GO lines are
  split client-side. It records accept/reject plus parse error numbers and
  offsets.
- **Live SQL Server** (official `mcr.microsoft.com/mssql/server` image pinned by
  digest, Developer edition, EULA accepted, random per-run SA password, no
  published ports, bounded readiness retry). `scripts/sqlserver_oracle.py` sends
  each conformance fixture with `SET PARSEONLY ON` (`sqlcmd` handles `GO`). A
  server verdict is *rejected* if it reports any parse error number;
  name-resolution and context errors such as 137, 178, 208, and 911 are recorded
  as binding errors and do not count. An undeclared variable (137) makes the
  server skip the statement and report misleading follow-on errors (156, 319) or
  hide real ones (119), so the harness declares each reported variable as
  `sql_variant` in that batch and re-checks it.

**Divergence registry:** `conformance/divergences.json` (schema version 1) lists
every known divergence. An entry names a `fixture` or inline `sql`, the
`dialects` (`sqlserver-2022`, `sqlserver-2025`), a `category`
(`recovery-contract`, `scriptdom-vs-sqlserver`, `intentional-parser-limitation`,
`known-parser-gap`), an `expected` block with the `result` of the `parser`,
`scriptdom` and `sqlserver` (plus optional `offsets` and `statements` for the
parser and ScriptDom, `errors` for SQL Server), a `reason`, and an optional
`tracking_issue`. The check is exact both ways: a fixture whose three verdicts
differ must be listed, and a listed entry must match what the oracles observe,
so fixing a divergence makes the job fail until the entry is removed. The normal
`cargo test` suite (`crates/tsql-engine/tests/divergences.rs`) validates the
registry and asserts the parser-side facts without any oracle. The owner chose to
keep the parser's recovery contract (keep a recovered statement, report every
nested WITH) rather than match ScriptDom's first-error behavior. A per-version
JSON report with all three results is uploaded. Snapshots are never edited to
satisfy an oracle. Both oracles are validation tools only; the library and
`cargo test` never need them.

Run it locally (nothing is published to the host; the dotnet SDK container runs
as root, so it works on a copy of the repository):

```bash
export MSSQL_SA_PASSWORD="Aa1!$(python3 -c 'import secrets; print(secrets.token_urlsafe(24))')"
docker run -d --name sqlserver-oracle -e ACCEPT_EULA=Y -e MSSQL_PID=Developer \
  -e MSSQL_SA_PASSWORD mcr.microsoft.com/mssql/server:2022-latest
cargo build -p tsql-parser-cli
mkdir -p target/sqlserver-oracle
docker run --rm -v "$PWD":/src:ro -v "$PWD/target/sqlserver-oracle":/out \
  mcr.microsoft.com/dotnet/sdk:8.0 bash -c 'cp -r /src /work && cd /work &&
  dotnet run -c Release --project tools/scriptdom-oracle -- conformance/manifest.json /out/scriptdom.json conformance/divergences.json'
python3 scripts/sqlserver_oracle.py wait --container sqlserver-oracle
python3 scripts/sqlserver_oracle.py compare --container sqlserver-oracle \
  --version 2022 --parser target/debug/tsql-parser-cli \
  --scriptdom-report target/sqlserver-oracle/scriptdom.json
docker rm -f sqlserver-oracle
```

Use `2025-latest` with `--version 2025` for the other profile. On 2025 the harness creates a scratch database with
`PREVIEW_FEATURES = ON` and parses there, because `VECTOR_SEARCH` is only
parsed with that setting and system databases refuse it. With a local
dotnet 8 SDK, run the tool directly instead of the second container.

## Release fuzzing and resource reporting

`tsql-fuzz` is an original, dependency-free-at-runtime T-SQL mutator. It uses a
seeded local PRNG and runs the public lexer, parser, generator, normalizer, and
conformance-value entry points. Every case checks exact token/trivia
reconstruction, deterministic normalization, panic freedom, semantic
parse/generate/reparse stability, and generator idempotence. Panic and invariant
failures are captured and minimized under the reproduction directory. Input is
accepted only as UTF-8; invalid bytes are rejected without reaching the parser.
The reviewed minimized regressions live in `fuzz/regressions`.

Run the deterministic PR/push-equivalent smoke:

```bash
python scripts/fuzz.py \
  --seed 322323232 \
  --iterations 500 \
  --max-runtime-ms 5000 \
  --timeout-seconds 90 \
  --reproduction-dir target/fuzz-smoke
```

Run a longer reproducible local pass:

```bash
python scripts/fuzz.py \
  --seed 1729 \
  --iterations 100000 \
  --max-input-bytes 8192 \
  --max-runtime-ms 600000 \
  --timeout-seconds 630 \
  --reproduction-dir target/nightly-fuzz
```

`max-runtime-ms` bounds completed work inside the harness, while the Python
timeout provides a hard kill for nontermination. `current-input.sql` remains in
the reproduction directory after a hard timeout. Panic and invariant failures
also produce a minimized `.sql` input and a JSON report. Promote a reviewed
failure only after its source hash, seed, failure class, and review metadata
are recorded in `fuzz/regressions/manifest.json`.

Measure exactly two throughput/RSS runs for each maintained performance fixture:

```bash
python scripts/performance.py --iterations 5000 --runs 2
```

The command writes `target/performance/metrics.json` and
`target/performance/performance-summary.md`. Statements/second measures the
parse pipeline; peak RSS is sampled from `/proc` on Linux or
`GetProcessMemoryInfo` on Windows without a private or third-party parser.
Unsupported host platforms fail explicitly rather than substituting a metric.
The `fuzz/performance` fixtures and `fuzz/performance/budgets.json` are
versioned inputs; the JSON policy is intentionally report-only until two stable
Linux and Windows CI baselines have been reviewed. A real local Windows/AMD64
two-run observation is preserved in
`fuzz/performance/baselines/windows-amd64-local.json`; it is not a universal
budget. Hosted observations from two successful workflow runs are preserved in
`fuzz/performance/baselines/github-actions-2026-12-06.json`, with explicit
per-platform, per-fixture report-only reference budgets in
`fuzz/performance/budgets.json`.

Acceptance criteria for release hardening are:

1. `cargo fmt`, Clippy with `-D warnings`, all workspace targets/features tests,
   rustdoc with `-D warnings`, and reviewed corpus verification remain clean.
2. The fixed-seed 500-case smoke completes on Linux and Windows for every push
   and pull request.
3. The scheduled Linux and Windows jobs complete three bounded 100,000-case
   seeds and upload every summary or minimized reproduction.
4. Every discovered crash or semantic invariant failure is represented by an
   approved, hash-checked minimized fixture.
5. Each performance fixture has two throughput and peak-RSS observations per
   platform; values are artifacts and comparisons, not enforced universal
   thresholds until two stable baselines are reviewed.
