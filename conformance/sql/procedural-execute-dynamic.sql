EXEC ('SELECT ' + @columns + N' FROM dbo.' + @table_name);
EXECUTE @statement;
