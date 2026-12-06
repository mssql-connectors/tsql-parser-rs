WITH source AS (SELECT id, value, retired FROM dbo.staging)
MERGE TOP (20) PERCENT INTO dbo.target AS target WITH (HOLDLOCK)
USING source ON target.id = source.id
WHEN MATCHED AND source.retired = 1 THEN DELETE
WHEN MATCHED THEN UPDATE SET target.value = source.value, target.revision += 1
WHEN NOT MATCHED BY TARGET THEN INSERT(id, value) VALUES(source.id, source.value)
WHEN NOT MATCHED BY SOURCE THEN UPDATE SET target.active = 0
OUTPUT $action, deleted.id, inserted.id
OPTION (RECOMPILE);
