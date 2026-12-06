IF @ready = 1
BEGIN
    WHILE @remaining > 0
    BEGIN
        SET @remaining -= 1;
        IF @remaining = 1 CONTINUE;
        IF @remaining = 0 BREAK;
    END
END
ELSE
BEGIN
    GOTO skipped;
END
skipped:
RETURN 0;
