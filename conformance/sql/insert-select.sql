INSERT dbo.destination(id, name)
SELECT id, name
FROM dbo.source
WHERE active = 1;
