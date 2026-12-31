INSERT dbo.destination(id)
EXECUTE dbo.load_rows @id = 1, @result = @result OUTPUT;
