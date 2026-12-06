BACKUP DATABASE [Sales] TO DISK = 'sales.bak'
WITH COMPRESSION, CHECKSUM, STATS = 10;
BACKUP LOG [Sales] TO URL = 'https://example.test/sales.log.bak';
