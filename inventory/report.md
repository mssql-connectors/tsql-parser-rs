# T-SQL syntax fidelity inventory

Revision `2026.12.7`; reference retrieval review `2026-12-07T15:31:36Z`; 84 independently grounded entries.

Counts are inventory units, not grammar-production or test-case counts. `passing` includes exact accepted/recovered/unsupported outcomes from profile runtime validation; `untested` identifies applicable entries without passing evidence. Committed inventory artifacts are generated with LF line endings and byte-checked by the offline validator.

## SQL Server 2022

| Family | Inventoried | Covered | Passing | Unsupported | Untested |
| --- | ---: | ---: | ---: | ---: | ---: |
| `lexical-batch` | 8 | 6 | 6 | 1 | 1 |
| `expressions` | 9 | 6 | 6 | 1 | 1 |
| `select-query` | 14 | 7 | 7 | 4 | 4 |
| `dml-output-merge` | 7 | 5 | 6 | 1 | 0 |
| `ddl-storage-programs` | 14 | 5 | 6 | 6 | 5 |
| `procedural-control-flow` | 6 | 5 | 5 | 1 | 1 |
| `execution-cursors-transactions` | 6 | 3 | 5 | 3 | 1 |
| `security` | 4 | 2 | 2 | 2 | 2 |
| `json-xml-graph` | 5 | 1 | 1 | 3 | 3 |
| `bulk-backup-restore-dbcc` | 5 | 0 | 0 | 5 | 5 |
| `service-broker` | 4 | 0 | 1 | 4 | 3 |

## SQL Server 2025

| Family | Inventoried | Covered | Passing | Unsupported | Untested |
| --- | ---: | ---: | ---: | ---: | ---: |
| `lexical-batch` | 8 | 6 | 6 | 1 | 1 |
| `expressions` | 9 | 6 | 6 | 3 | 3 |
| `select-query` | 14 | 7 | 7 | 4 | 4 |
| `dml-output-merge` | 7 | 5 | 6 | 1 | 0 |
| `ddl-storage-programs` | 14 | 5 | 6 | 6 | 5 |
| `procedural-control-flow` | 6 | 5 | 5 | 1 | 1 |
| `execution-cursors-transactions` | 6 | 3 | 5 | 3 | 1 |
| `security` | 4 | 2 | 2 | 2 | 2 |
| `json-xml-graph` | 5 | 1 | 1 | 4 | 4 |
| `bulk-backup-restore-dbcc` | 5 | 0 | 0 | 5 | 5 |
| `service-broker` | 4 | 0 | 1 | 4 | 3 |

## Azure SQL

| Family | Inventoried | Covered | Passing | Unsupported | Untested |
| --- | ---: | ---: | ---: | ---: | ---: |
| `lexical-batch` | 8 | 0 | 0 | 0 | 0 |
| `expressions` | 9 | 0 | 0 | 0 | 0 |
| `select-query` | 14 | 0 | 0 | 0 | 0 |
| `dml-output-merge` | 7 | 0 | 0 | 0 | 0 |
| `ddl-storage-programs` | 14 | 0 | 0 | 0 | 0 |
| `procedural-control-flow` | 6 | 0 | 0 | 0 | 0 |
| `execution-cursors-transactions` | 6 | 0 | 0 | 0 | 0 |
| `security` | 4 | 0 | 0 | 0 | 0 |
| `json-xml-graph` | 5 | 0 | 0 | 0 | 0 |
| `bulk-backup-restore-dbcc` | 5 | 0 | 0 | 0 | 0 |
| `service-broker` | 4 | 0 | 0 | 0 | 0 |

## Azure Synapse

| Family | Inventoried | Covered | Passing | Unsupported | Untested |
| --- | ---: | ---: | ---: | ---: | ---: |
| `lexical-batch` | 8 | 0 | 0 | 0 | 0 |
| `expressions` | 9 | 0 | 0 | 0 | 0 |
| `select-query` | 14 | 0 | 0 | 0 | 0 |
| `dml-output-merge` | 7 | 0 | 0 | 0 | 0 |
| `ddl-storage-programs` | 14 | 0 | 0 | 0 | 0 |
| `procedural-control-flow` | 6 | 0 | 0 | 0 | 0 |
| `execution-cursors-transactions` | 6 | 0 | 0 | 0 | 0 |
| `security` | 4 | 0 | 0 | 0 | 0 |
| `json-xml-graph` | 5 | 0 | 0 | 0 | 0 |
| `bulk-backup-restore-dbcc` | 5 | 0 | 0 | 0 | 0 |
| `service-broker` | 4 | 0 | 0 | 0 | 0 |

## Microsoft Fabric

| Family | Inventoried | Covered | Passing | Unsupported | Untested |
| --- | ---: | ---: | ---: | ---: | ---: |
| `lexical-batch` | 8 | 0 | 0 | 0 | 0 |
| `expressions` | 9 | 0 | 0 | 0 | 0 |
| `select-query` | 14 | 0 | 0 | 0 | 0 |
| `dml-output-merge` | 7 | 0 | 0 | 0 | 0 |
| `ddl-storage-programs` | 14 | 0 | 0 | 0 | 0 |
| `procedural-control-flow` | 6 | 0 | 0 | 0 | 0 |
| `execution-cursors-transactions` | 6 | 0 | 0 | 0 | 0 |
| `security` | 4 | 0 | 0 | 0 | 0 |
| `json-xml-graph` | 5 | 0 | 0 | 0 | 0 |
| `bulk-backup-restore-dbcc` | 5 | 0 | 0 | 0 | 0 |
| `service-broker` | 4 | 0 | 0 | 0 | 0 |
