WAITFOR DELAY '00:00:01';
IF @cancelled = 1 GOTO cancelled;
WAITFOR TIME '12:00:00';
cancelled:
PRINT N'complete';
