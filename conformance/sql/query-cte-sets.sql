WITH q(id) AS (SELECT id FROM dbo.active) SELECT id FROM q UNION ALL SELECT id FROM dbo.archived INTERSECT SELECT id FROM dbo.retained;
