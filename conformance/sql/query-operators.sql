SELECT t.id, t.*, -amount, ~flags, amount + tax * 2, a !< b, payload -> '$.name' FROM dbo.items t;
