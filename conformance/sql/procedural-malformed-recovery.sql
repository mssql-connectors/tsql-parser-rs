IF @ready = 1
BEGIN
    SET @value
    PRINT 'unreachable';
END
SELECT @value;
