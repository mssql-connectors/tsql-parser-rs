# T-SQL lexer/parser implementation plan

## 1. Outcome and invariants

Build an original Rust 2021 T-SQL lexer/parser with stable public contracts and
compatibility measured against reviewed, sanitized normalized fixtures. The first
milestone is contract-only: consumers can inject lexer, parser, and generator
implementations, while the default components fail explicitly. No public API may
claim to parse, format, or visit unsupported syntax.

Permanent invariants:

1. Bytes in `Source` are the coordinate system. `Span` offsets are byte offsets
   with half-open ranges and must remain valid UTF-8 boundaries where they
   represent source text.
2. Tokens retain exact spelling and trivia. Lossy normalization belongs only in
   conformance adapters, never in the production token stream.
3. Diagnostics are data, not exceptions; infrastructure/unsupported conditions
   are `Err(EngineError)`. A parser may return an AST plus error diagnostics.
4. Dialect selection is explicit and appears in every lex, parse, generate, and
   compatibility request. There is no environment-dependent implicit dialect.
5. Model and API changes are semver-sensitive. Internal grammar experiments
   cannot leak concrete AST details through facade types.
6. Public compatibility inputs are SQL-only fixture files and normalized JSON
   snapshots already committed to this repository. External source code, tools,
   services, credentials, and raw outputs are not build or test dependencies.

## 2. Architecture and dependency direction

```text
tsql-model
    ^
    |
tsql-api
   ^  ^
   |  |
tsql-engine ----> tsql-facade
   ^
tsql-differential

tsql-parser-cli --> tsql-facade
```

Allowed ownership:

- `tsql-model` owns deterministic value types only and depends on no workspace
  crate.
- `tsql-api` owns interfaces and cross-stage request/results; it depends only on
  `tsql-model`.
- `tsql-engine` owns plugin composition and explicit default implementations; it
  depends on `tsql-api` and `tsql-model`.
- `tsql-facade` owns consumer-facing wiring and may re-export model/API contracts.
  It depends on the engine and contracts.
- `tsql-differential` owns fixture/snapshot contracts, normalization, and public
  comparison behavior. It depends on model/API and the committed-data formats,
  not a concrete parser or external reference implementation.
- `tsql-parser-cli` owns argument and exit-code handling only; it depends on the
  facade.

Production rules:

- reverse dependencies from model/API into implementations are forbidden;
- examples and tests use public traits rather than private parser state;
- new crates require an ownership statement and a dependency-direction review;
- plugins are supplied as `Send + Sync` trait objects so embedders can replace any
  stage without forking the facade.

## 3. Public contracts

### Source and location

- `SourceId` is an opaque stable identifier; `Source` owns a name and shared UTF-8
  text.
- `Span { start, end }` is half-open bytes. Empty spans are valid at token
  boundaries. Constructors reject `start > end`; source-aware helpers later add
  UTF-8-boundary validation.
- `Trivia` records kind, span, and exact text. `Token` records kind, span, exact
  text, and attached leading trivia. Trailing trivia is represented as the next
  token's leading trivia or as EOF leading trivia.
- `TokenKind` is a versioned semantic category; lexer-specific keywords remain
  tagged by category plus spelling. Unknown and invalid-byte policy is explicit.

### Diagnostics

`Diagnostic` contains severity, stable code, message, and optional span. Recovery
diagnostics use codes grouped by lexer/parser/generator stage. Diagnostic order is
deterministic by source offset, then code. Fatal infrastructure failures are
typed `EngineError` values, not diagnostic fallbacks.

### Dialects

`Dialect` contains the SQL family and SQL Server compatibility version. The
declared initial matrix is:

| Capability | SQL Server 2022 | SQL Server 2025 | T-SQL outside documented matrix |
| --- | --- | --- | --- |
| Contract/DI smoke | supported | supported | declared unsupported |
| Lexing | not implemented at bootstrap | not implemented at bootstrap | unsupported |
| Parsing | not implemented at bootstrap | not implemented at bootstrap | unsupported |
| Generation | not implemented at bootstrap | not implemented at bootstrap | unsupported |

The matrix expands only when committed corpus evidence and approved snapshot
profiles exist. Version-specific behavior is represented by dialect data, not
scattered `if` checks.

### AST, visitors, and generation

- `Script` is the root and owns statements plus a span. Statements are currently
  `Empty` and `Unknown`; concrete nodes are added only for grammar accepted by
  implementation tests.
- Every AST node retains spans, but synthetic nodes can use explicit empty spans.
- Node IDs are stable within one parse. Public equality is structural, excluding
  allocation addresses.
- `AstVisitor` uses a depth-first pre-order traversal with overridable default
  methods. Future mutable or fallible transforms get separate traits.
- `Generator` accepts an AST and dialect and either emits exact deterministic SQL
  or returns `EngineError::Unsupported`; it cannot silently omit nodes.

### Lexer/parser interfaces

- `Lexer::lex(Source, Dialect) -> LexOutput`.
- `Parser::parse(Source, Dialect, LexOutput) -> ParseOutput`.
- `LexOutput` and `ParseOutput` carry diagnostics and the syntax built to that
  stage. The engine stops on an `Err`; diagnostics alone continue to consumers.
- Plugins expose a stable `name()` for telemetry and differential reports.

## 4. Staged implementation

### Stage 0: executable contracts (this milestone)

Acceptance: workspace formats, builds, clippies, and tests; unsupported defaults
fail explicitly; injected lexer/parser plugins complete a smoke parse; and the
normalized snapshot harness detects matches, mismatches, invalid hashes,
unapproved data, and missing snapshots.

### Stage 1: source-safe lexer

- Implement UTF-8, whitespace/newline, identifiers, delimited identifiers,
  strings, numbers, comments, operators, punctuation, variables, and EOF.
- Add token corpus snapshots, malformed UTF-8 entry-point checks, fuzz targets,
  round-trip checks (`concat(token text + trivia) == source`), and diagnostic
  spans.
- Exit criterion: all declared lexical constructs have positive, negative, and
  boundary cases, with full source preservation.

### Stage 2: statements and recovery

- Parse batches, GO-separated script framing, SELECT basics, expressions, DML,
  DDL, variables, CTEs, and control flow in measured increments.
- Establish precedence tables and synchronization sets per statement family.
- Recovery must consume or diagnose; loops without progress are rejected by a
  test invariant.
- Exit criterion: recovery diagnostics have non-overlapping primary spans and no
  panic for any corpus or fuzz input.

### Stage 3: visitor/generator fidelity

- Add complete immutable visitor dispatch for every AST variant.
- Generator emits every supported node, preserves semantic spelling where the
  node contract promises it, and reports unsupported forms.
- Exit criterion: parse -> generate -> parse is structurally normalized equal,
  repeated generation is byte-idempotent, and every node has visitor coverage.

### Stage 4: compatibility hardening

- Fill corpus gaps by measured support-family misses.
- Add version gates, `dialect-as-observed` diagnostics, and performance budgets.
- Exit criterion: declared support matrix thresholds pass for two consecutive
  pinned compatibility-snapshot and corpus revisions.

## 5. Microsoft Learn provenance and review

This project may use Microsoft Learn SQL Server language-reference pages as
grammar evidence without copying page text into fixtures. Each grammar decision
stores a review record containing:

1. canonical Learn URL and page title;
2. access UTC date and page/commit metadata when available;
3. SQL product/version scope;
4. original derived rule summary written by this project;
5. mapped AST nodes, lexer tokens, diagnostic codes, and conformance cases;
6. reviewer, decision (`accepted/rejected/needs-evidence`), and notes for
   ambiguity or undocumented server behavior.

Workflow: collector records references -> grammar owner writes an original
contract summary -> parser owner reviews implementation mapping -> fidelity owner
adds independently reviewed compatibility cases -> two reviewers approve before
a support-matrix entry moves from experimental to declared. Changes to source
pages trigger a manual review task, not automatic test-bypass or silent grammar
updates.

## 6. Frozen compatibility snapshots and normalized fidelity

Public CI has exactly one compatibility-data dependency: approved files committed
under this repository's neutral corpus/snapshot directories. It never builds,
restores, references, fetches, or executes an external reference implementation.
No external source checkout, package feed, service, credential, raw dump, or
internal test project participates in public build or test.

An approved offline export process may run in a separately controlled
environment and produce only the project-owned sanitized JSON contract. Before
anything is copied into this repository, the export package must pass:

1. **license/IP review**: exported SQL and metadata may be redistributed under the
   repository's terms; copied implementation output is prohibited;
2. **privacy/security review**: no customer data, credentials, host/user names,
   absolute paths, identifiers, stack traces, or payload fields beyond the
   allowlisted schema;
3. **provenance review**: each case has a neutral corpus/profile revision, source
   text hash, normalized expectation hash, generator identity/version, and
   export timestamp;
4. **human approval**: reviewers and review-state metadata are required, and raw
   tooling logs remain outside the repository.

The committed snapshot envelope is a JSON object with:

- `schema_version` and a versioned normalization `profile_id`/`profile_version`;
- `case_id`, dialect identifier, `source_sha256`, `corpus_revision`, and
  `normalizer_revision`;
- a sanitized `NormalizedObservation` payload;
- SHA-256 of the canonical observation payload;
- license/privacy review identifiers, approval status, reviewers, and export UTC
  timestamp.

The Rust comparison layer verifies schema/profile support, case identity, source
and observation hashes, approved review state, and exact normalized equality. A
missing, malformed, stale, tampered, or unapproved snapshot is an explicit error,
not an inferred pass or mismatch. Public CI compares the Rust result only to that
frozen JSON expectation.

Normalized observations contain:

- ordered token category, spelling, trivia category, and source span;
- normalized statement-node types, child order, and public semantic fields;
- diagnostic severity/code group, primary span, and recoverable-fatal state;
- generator validity, second parse equivalence, and idempotence.

Raw implementation class/type names, memory addresses, OS paths, punctuation in
diagnostic prose, and formatter whitespace are excluded unless explicitly mapped
to the contract. Every adapter mapping has fixture tests. A mismatch report
contains a minimal reviewed SQL slice, dialect, profile revisions, normalized
sides, and a reproduction command, but never raw external output or code.

Snapshot comparison separates:

- **agreement**: Rust parse/generate state matches the frozen observation;
- **subject defect**: subject disagrees on a support-declared construct;
- **snapshot defect**: committed metadata or normalization violates its own
  schema, review, or hash contract;
- **unsupported by declaration**: neither side is scored against the support
  metric, but the case remains inventoried.

### Generic SQL fixture import contract

Future large compatibility corpora may originate in any approved external test
inventory. Manual/internal export tooling, outside this repository's dependency
graph, may submit only:

- SQL-only case input;
- a neutral stable case ID (not an external class/test name);
- dialect and compatibility-profile identifiers;
- corpus revision plus a SHA-256 of the exact SQL bytes;
- allowlist entry, license/IP review ID, and privacy review ID;
- approval state, reviewers, and generated UTC timestamp.

The export path maps or removes external names before review. Submitted packages
must not include source code, test classes, expected values copied from an
implementation, dependencies, absolute paths, comments containing private
context, or internal project references. A reviewer copies approved SQL into a
neutral corpus directory and writes the separate import metadata manifest. Rust
builds and tests use only those committed SQL files and manifests; they never
consume or reference the originating project at runtime.

Expected Rust outcomes are independently authored from documented grammar
behavior or derived from separately approved normalized compatibility fixtures.
They are never copied from implementation outputs and remain subject to normal
code review.

### Regeneration and drift

Snapshots are regenerated by a separate, access-controlled workflow. Regeneration
first validates the allowlist and reviews, writes a candidate JSON package with a
new profile/corpus revision and hashes, then requires review before a commit.
Regeneration is never invoked by public CI and has no path from a public workflow
to external credentials or tools.

Each public run detects:

- source file and metadata hash drift;
- case additions, removals, renames, or dialect/profile changes;
- normalization-schema or profile-version changes;
- missing/duplicate case IDs;
- expectation hash mismatches and stale review status.

Intentional semantic changes require an updated snapshot, reviewed manifest, and
support-matrix delta in one change. Accidental drift fails closed. Old profiles
may coexist during migration only with explicit retention and expiry metadata.

## 7. Corpora, fuzzing, recovery, and round trips

Corpus buckets:

- `hand-authored`: focused boundary and regression cases with stated intent;
- `learn-derived`: original cases linked to reviewed Learn provenance;
- `compatibility-minimized`: reduced snapshot mismatches reviewed and approved;
- `real-world`: only data with checked-in permission; secrets and identifying
  data are prohibited;
- `adversarial`: nested comments, long identifiers, deep expressions, malformed
  delimiters, mixed newlines, bidi/Unicode boundaries, and invalid encodings.

Each corpus entry carries dialect, expected support state, expected diagnostics,
and tags. A corpus change updates coverage counts and support-family inventory.

Fuzzing:

- target lexer, parser, generator, differential normalizer, and combined pipeline;
- require bounded time/memory, no panic, no infinite recovery, valid spans, and
  source preservation for lexed tokens;
- continuously run short smoke fuzz in PR CI; retain nightly/weekly long fuzzing
  and deduplicated crashes with a minimized regression.

Round-trip checks:

1. lexical concatenation reproduces every input byte;
2. parse after generation has equal normalized AST and diagnostics;
3. `generate(parse(generate(parse(source)))) == generate(parse(source))`;
4. formatting changes no token meaning for declared constructs;
5. visitor traversal reaches each node exactly once.

## 8. Fidelity metrics and support matrix

Required reports have denominators and feature tags; headline pass percentage
alone is insufficient.

- lexer exact-token agreement / all executable lexical cases;
- parser normalized-AST agreement / all declared parse cases;
- diagnostic-class and span agreement / all expected-error cases;
- recovery completion and progress / all malformed cases;
- round-trip structural fidelity / all generated declared cases;
- generation idempotence / all generated declared cases;
- fuzz crash-free executions and unique crash count;
- throughput and peak RSS for fixed large-script benchmarks.
- line, region, and branch coverage for every maintained crate, reported with
  exact covered/total counts and explicit test-only/generated classifications.

A support-family row declares `experimental`, `supported`, or `unsupported`,
syntax subfamily, dialect, minimum required corpus count, expected known
mismatches with issue IDs, and metric threshold. `supported` requires 100%
invariant tests (spans, no panic, source preservation) and at least 99% frozen
snapshot agreement on the audited corpus; deviations require an issue-linked,
construct-level exception. The initial bootstrap matrix declares DI contracts
only; grammar rows remain unimplemented until Stage 1/2 evidence exists.

### Test and coverage requirement

Every maintained module must have both unit tests and integration coverage. The
required target is at least 95% line, region, and branch coverage per maintained
crate. Tests must exercise observable behavior rather than constants/accessors:
boundary and malformed inputs, no-panic guarantees, public API contracts,
dependency injection/replacement, lexer/parser/generator interactions,
diagnostics and recovery, snapshots, corpus drift, CLI exit behavior, and
round-trip/unsupported behavior.

`cargo-llvm-cov` on nightly LLVM branch instrumentation is the reproducible
measurement tool; normal build, lint, and test jobs remain on stable. The
checked-in reporting script runs all workspace targets/features, emits raw JSON
plus a Markdown per-crate report, classifies only explicit test-only, generated,
or intentionally untestable files, and can fail below 95% with `--enforce`. CI
always publishes the exact report and LCOV/raw JSON artifacts. While a maintained
crate is below 95%, the milestone report must list the exact measured gap, its
uncovered behavior, the next test cases, and the blocker if one exists; snapshots
are never changed merely to improve coverage.

Once all maintained crates have met 95% consistently on Linux for two consecutive
validated revisions, the coverage job becomes a required merge/release gate by
running `coverage.py --enforce --target 95`. New source is ineligible for a broad
coverage exclusion. Any generated or genuinely untestable file requires a
file-specific rationale, owner, removal/reassessment date, and CI report entry.

## 9. Agentic parallel work decomposition

The work decomposes by contract owner, not by syntax area alone. One agent owns a
contract write at a time:

| Agent scope | Exclusive write ownership | Inputs/acceptance |
| --- | --- | --- |
| Model/contracts | `tsql-model`, `tsql-api` | approved ADR; downstream compile |
| Lexer | lexer implementation and token corpus | frozen token/span contracts |
| AST | parser node definitions and visitor additions | grammar decision record |
| Statement parser A | one assigned statement family and tests | AST approval; no shared visitor edits |
| Statement parser B | a disjoint statement family and tests | same frozen contracts |
| Generator | assigned node serializers and golden expectations | frozen AST for those nodes |
| Differential/provenance | normalizers, corpus/snapshot metadata, metrics | frozen snapshot contracts |
| CI/performance | workflows, budgets, report schema | no grammar/model changes |

Non-overlapping rule: agents may prepare patches for disjoint paths, but only the
contract owner edits shared enums/traits; parser agents consume released
snapshot revisions. Integration agent resolves only mechanical rebasing and never
changes grammar decisions. Before merge, parallel patches pass shared
contract-conformance tests and a declared conflict check for enum names, node
IDs, diagnostic codes, dialect flags, and corpus IDs.

## 10. CI gates

Bootstrap PR gate (implemented):

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets
```

Subsequent required gates:

1. compile/test on pinned Linux and Windows stable toolchains with `Cargo.lock`;
2. deny warnings, dependency advisories, undeclared unsafe code, and public
   contract breakage without a version decision;
3. run corpus, span, no-progress recovery, round-trip, visitor-completeness,
   and idempotence suites;
4. load only committed SQL/JSON compatibility fixtures, validate every manifest
   hash and approval field, and compare normalized Rust results to frozen
   expectations;
5. measure exact per-crate line/region/branch coverage and publish raw/report
   artifacts; enforce at least 95% for every maintained crate once stable;
6. run short fuzz smoke with fixed time, then nightly extended fuzz;
7. enforce support-matrix thresholds and reject denominator/corpus regressions;
8. benchmark fixed large inputs and fail material regressions beyond a reviewed
   baseline;
9. block Learn provenance records that are stale, unreviewed, or missing mapping;
10. block snapshot or fixture additions with external-project identifiers, raw
   implementation references, missing reviews, or unverifiable hashes.

Failures are never hidden by snapshots: updates require a reviewed semantic diff,
and baseline exceptions are construct-, dialect-, and tool-revision-specific.
