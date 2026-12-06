DECLARE @id int = 1;
IF @id > 0
BEGIN
    SELECT @id AS id;
    UPDATE dbo.queue SET state = 'running' WHERE id = @id;
END;
EXECUTE dbo.process_queue @id = @id;
