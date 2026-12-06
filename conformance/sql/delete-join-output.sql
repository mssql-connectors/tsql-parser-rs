DELETE TOP (5) target
OUTPUT deleted.id, deleted.value INTO dbo.audit(id, value)
FROM dbo.target AS target
JOIN dbo.expired AS expired ON target.id = expired.id
WHERE target.retired = 0
OPTION (MAXDOP 1);
