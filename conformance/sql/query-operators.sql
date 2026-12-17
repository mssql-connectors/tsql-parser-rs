SELECT t.id, t.*, -amount, ~flags, amount + tax * 2,
       CASE WHEN a !< b THEN 1 ELSE 0 END,
       JSON_VALUE(payload, '$.name')
FROM dbo.items t;
