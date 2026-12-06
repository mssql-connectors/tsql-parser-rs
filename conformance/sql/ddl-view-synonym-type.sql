CREATE OR ALTER VIEW sales.active_orders (id, amount)
WITH SCHEMABINDING
AS
SELECT id, amount FROM sales.[Order] WHERE amount > 0;
GO
CREATE SYNONYM sales.remote_order FOR [server].[db].[sales].[Order];
GO
CREATE TYPE sales.money_type FROM decimal(19,4);
GO
CREATE TYPE sales.order_items AS TABLE (
    id int NOT NULL PRIMARY KEY,
    amount decimal(10,2) DEFAULT (0)
);
