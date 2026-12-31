USE [Sales];
TRUNCATE TABLE [Sales].[dbo].[Staging];
TRUNCATE TABLE dbo.t WITH (PARTITIONS (1, 2 TO 4));
BEGIN
  USE [Sales];
  TRUNCATE TABLE #t
END
IF 1 = 1 USE [Sales] ELSE TRUNCATE TABLE dbo.t;
USE "Sales";
