MERGE INTO dbo.target AS target
USING (
  SELECT source.id, source.value
  FROM dbo.source AS source
  JOIN dbo.flags AS flags ON source.id = flags.id
  WHERE flags.enabled = 1
) AS incoming
ON target.id = incoming.id
WHEN MATCHED AND incoming.value IS NOT NULL THEN
  UPDATE SET target.value = incoming.value
WHEN NOT MATCHED BY TARGET THEN
  INSERT(id, value) VALUES(incoming.id, DEFAULT);
