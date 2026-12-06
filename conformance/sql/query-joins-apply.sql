SELECT o.id, i.name FROM dbo.orders o LEFT OUTER JOIN dbo.items i ON o.id = i.order_id CROSS APPLY dbo.expand(o.payload) x OUTER APPLY (SELECT 1 AS n) d;
