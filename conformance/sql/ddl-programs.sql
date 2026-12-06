CREATE PROCEDURE sales.record_order
    @id int = 0,
    @message varchar(100) OUTPUT
WITH ENCRYPTION
AS
BEGIN
    IF @id = 0
        RETURN;
    SELECT @id AS id;
END;
GO
CREATE FUNCTION sales.next_id(@id int)
RETURNS int
WITH SCHEMABINDING
AS
BEGIN
    RETURN @id + 1;
END;
GO
CREATE FUNCTION sales.active_order_ids()
RETURNS TABLE
AS
RETURN SELECT id FROM sales.[Order] WHERE amount > 0;
