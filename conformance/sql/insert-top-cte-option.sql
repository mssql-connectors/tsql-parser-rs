WITH source AS (SELECT id FROM dbo.ready)
INSERT TOP (5) PERCENT INTO dbo.destination(id)
SELECT id FROM source
OPTION (MAXDOP 1);
