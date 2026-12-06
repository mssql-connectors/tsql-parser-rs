MERGE dbo.target AS target
USING dbo.source AS source ON target.id = source.id
WHEN MATCHED THEN UPDATE SET target.value = source.value
