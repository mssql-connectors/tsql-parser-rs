EXECUTE @return_status = dbo.process_item
    @id = 7,
    @mode = DEFAULT,
    @answer OUTPUT;
