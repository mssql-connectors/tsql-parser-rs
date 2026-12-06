SELECT DISTINCT TOP (5) PERCENT region, SUM(amount) AS total INTO dbo.summary FROM dbo.sales WHERE active = 1 GROUP BY region HAVING SUM(amount) > 10 ORDER BY total DESC;
