DELETE FROM dbo.items
WHERE CURRENT OF item_cursor;
