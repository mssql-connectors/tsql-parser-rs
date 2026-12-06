MERGE dbo.target AS t
USING (VALUES (1, 'one'), (2, 'two')) AS source(id, name)
ON t.id = source.id
WHEN MATCHED THEN UPDATE SET t.name = source.name
WHEN NOT MATCHED THEN INSERT(id, name) VALUES(source.id, source.name)
OUTPUT $action, inserted.id INTO dbo.merge_audit(action, id);
