RESTORE DATABASE [Sales] FROM DISK = 'sales.bak'
WITH RECOVERY, REPLACE;
RESTORE LOG [Sales] FROM URL = 'https://example.test/sales.log.bak'
WITH NORECOVERY;
