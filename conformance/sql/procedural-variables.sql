DECLARE @id int = 1, @name nvarchar(40) = N'initial';
SET @id += 2;
SELECT @name = name, @id = id FROM dbo.items WHERE active = 1;
PRINT @name;
RETURN @id;
