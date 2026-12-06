MERGE dbo.target AS target
USING dbo.source AS source ON target.id = source.id
WHEN NOT MATCHED BY TARGET THEN DELETE;
