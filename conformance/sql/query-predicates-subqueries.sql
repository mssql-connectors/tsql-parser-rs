SELECT * FROM dbo.orders o WHERE EXISTS (SELECT 1 FROM dbo.items i WHERE i.order_id = o.id) AND o.state IN ('new','held') AND o.total BETWEEN 10 AND 100 AND o.note NOT LIKE '%test%' ESCAPE '!';
