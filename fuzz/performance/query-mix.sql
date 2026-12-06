WITH q AS (
    SELECT id, region, amount
    FROM dbo.sales
    WHERE amount IS NOT NULL
)
SELECT region, SUM(amount) OVER (PARTITION BY region ORDER BY id) AS running_amount
FROM q
WHERE id IN (SELECT id FROM dbo.active_sales)
ORDER BY region, id
OFFSET 0 ROWS FETCH NEXT 100 ROWS ONLY;
UPDATE dbo.sales SET amount = amount * 1.01 WHERE region = 'west';
INSERT INTO dbo.audit(message) VALUES ('release-check');
