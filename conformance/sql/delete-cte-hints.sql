WITH removable AS (SELECT id FROM dbo.candidates WHERE score < 0)
DELETE FROM dbo.items WITH (READPAST)
FROM dbo.items AS item
JOIN removable ON item.id = removable.id;
