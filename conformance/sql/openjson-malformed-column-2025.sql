DECLARE @doc nvarchar(max) = N'{"id":1}';
SELECT * FROM OPENJSON(@doc) WITH (id int '$.id' AS JSON '$.other') AS j(a);
SELECT 901;
