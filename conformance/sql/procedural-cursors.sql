DECLARE @row_cursor CURSOR;
DECLARE item_cursor CURSOR GLOBAL SCROLL FOR
    SELECT id, note FROM dbo.items ORDER BY id;
OPEN item_cursor;
FETCH ABSOLUTE 2 FROM item_cursor INTO @id, @note;
CLOSE item_cursor;
DEALLOCATE item_cursor;
