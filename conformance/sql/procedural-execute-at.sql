EXECUTE ('SELECT @@SERVERNAME') AT ReportingServer;
EXECUTE @status = dbo.remote_job @id = 7 AT Linked01;
