# Release readiness runbook (dry run only)

First tranche of issue #57. This runbook covers **local readiness checks only**.
Nothing here publishes, tags, creates a GitHub release, or touches registry
credentials. The following are intentionally undecided and out of scope until
the owner approves them: the versioning scheme, changelog generation, tag- or
OIDC-based publish workflows, the first-publish bootstrap, rollback/yank
procedure, and JS/Python bindings.

As of the issue comment, no workspace crate exists on crates.io, and no current
workflow publishes. Note the facade crate's package name is `tsql-parser`
(directory `crates/tsql-facade`).

## Run the dry run

```bash
python3 scripts/release_check.py                          # manifest checks, no cargo needed
python3 scripts/release_check.py --gates                  # plus the existing CI gates
python3 scripts/release_check.py --gates --package-list   # plus `cargo package --list` per crate
python3 scripts/release_check.py --gates --print-only     # show commands without running
```

Gates mirror `.github/workflows/tsql-parser.yml`: check, fmt, clippy, tests,
doctests, rustdoc with warnings denied, conformance verification, inventory
validation, and the deterministic fuzz smoke. The script exits non-zero when any
gate fails or any manifest blocker is found, and always ends with
`NOT READY` or `READY`; `READY` is not a release approval.

Run the gates only in an environment where executing repository code and build
scripts is acceptable. The heavier scheduled fuzz
(`.github/workflows/release-fuzz.yml`) is not part of this script; dispatch it
manually on the exact release head and record the run link.

## Manifest checks

The script reads manifests only (no network) and reports:

- missing LICENSE file for the declared `MIT` license;
- missing `version`, `license`, `description`, or `repository` per crate;
- missing `readme` targets;
- internal path dependencies without a `version`, which `cargo publish` rejects.

Fixing these requires deciding the version policy, so they are reported rather
than changed here.

## Release checklist (manual, pending owner decisions)

1. Confirm the commit is on `main` with passing CI and a passing manual
   `release-fuzz.yml` run for the same SHA.
2. Run `python3 scripts/release_check.py --gates --package-list` and resolve
   every `BLOCKER` and failure.
3. Stop. Version bump, tagging, publishing, and release notes await an approved
   release design.
