INSERT INTO dbo.audit(id, note)
EXECUTE dbo.capture
    @id = @id,
    @note = N'processed';
