MERGE INTO dbo.target WITH (HOLDLOCK, INDEX(1)) AS tgt
USING dbo.source AS src ON tgt.id = src.id
WHEN MATCHED THEN DELETE;
MERGE dbo.target WITH (SERIALIZABLE) t2
USING dbo.source AS src ON t2.id = src.id
WHEN NOT MATCHED THEN INSERT(id) VALUES(src.id);
