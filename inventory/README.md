# T-SQL syntax inventory

[`catalog.json`](catalog.json) is the reviewed source catalog. It records original
test SQL, Microsoft Learn provenance, profile status, parser/test links, and
scoped implementation gaps independently of the current AST.
`scripts/inventory.py refresh` expands it into the machine-readable
[`entries.json`](entries.json), checks a reviewed baseline in
[`manifest.json`](manifest.json), and renders [`report.md`](report.md).
[`schema.json`](schema.json) is the public entry schema.

The inventory is a bounded audit of statement families and notable productions;
it is not a claim that every Microsoft Learn grammar production or combination
is implemented. SQL Server 2022/2025 are the implementation denominator.
Azure SQL, Synapse, and Fabric are inventoried separately and remain out of the
initial parser profile. `GO` is included as a utility-side batch command, not a
T-SQL statement sent to the server.

## Offline validation

```bash
python scripts/inventory.py validate
```

This command uses only committed approved files. It fails on stale report data,
missing statuses, removed/revised inventory entries, stale parser/test/fixture
IDs, unreviewed provenance, or a covered/unsupported contradiction.

## Refresh and review workflow

Refreshing never scrapes Microsoft Learn during CI or normal validation. A
reviewer should:

1. inspect the relevant living Microsoft Learn pages manually and record only
   original, non-production SQL;
2. edit `catalog.json` with URL, page/version/applicability, retrieval date,
   rationale, expected AST/diagnostic semantics, stable fixture/test IDs, and a
   linked gap issue where applicable;
3. review platform/version/deprecated/compatibility classifications and confirm
   license, privacy, and IP metadata;
4. run the explicit baseline command:

   ```bash
   INVENTORY_REFRESH_REVIEWED=1 python scripts/inventory.py refresh
   ```

5. inspect the generated entry/report diff, ensure every removal is intentional,
   and run `python scripts/inventory.py validate`.

The environment guard is a review checkpoint, not an authorization mechanism.
Inventory removal or rebaselining requires the same pull-request review as any
other support claim.
