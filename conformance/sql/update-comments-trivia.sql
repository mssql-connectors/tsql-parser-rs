/* update aliases and nested sources */
UPDATE a
SET a.value = q.value -- preserve trivia outside the AST
FROM dbo.alpha AS a
JOIN (SELECT id, value FROM dbo.queue WHERE enabled = 1) AS q
  ON a.id = q.id
WHERE a.version < 3;
