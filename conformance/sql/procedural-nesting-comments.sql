/* outer */
BEGIN
    IF @enabled = 1
    BEGIN
        -- nested loop
        WHILE @counter < 3
            SET @counter += 1;
    END;
END
