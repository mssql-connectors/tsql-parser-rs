CREATE TABLE dbo.Typed (
    id int,
    amount decimal(19, 4),
    text_value varchar(max),
    document xml(CONTENT dbo.DocumentCollection),
    spatial geometry,
    hierarchy hierarchyid,
    json_value json,
    embedding vector(3, float32)
);
SELECT j.id, j.tags
FROM OPENJSON('{"id":1,"tags":["a","b"]}')
WITH (id int '$.id', tags nvarchar(max) AS JSON) AS j;
SELECT BulkData = CONVERT(varbinary(max), payload.BulkColumn)
FROM OPENROWSET(BULK 'data.bin', SINGLE_BLOB) AS payload;
