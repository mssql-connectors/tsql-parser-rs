DECLARE @doc nvarchar(max) = N'{"id":1}';
SELECT * FROM OPENJSON(@doc) WITH () AS j;
SELECT 901;
