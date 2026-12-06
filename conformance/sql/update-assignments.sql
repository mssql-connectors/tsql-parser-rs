WITH source AS (SELECT id, amount FROM dbo.staging WHERE ready = 1)
UPDATE TOP (4) PERCENT dbo.balance AS b WITH (ROWLOCK)
SET b.amount += source.amount, b.note = DEFAULT, b.revision *= 2
OUTPUT deleted.amount, inserted.amount AS new_amount
FROM dbo.balance AS b JOIN source ON b.id = source.id
WHERE b.active = 1
OPTION (RECOMPILE);
