BEGIN TRANSACTION work;
SAVE TRANSACTION checkpoint_one;
UPDATE dbo.items SET active = 0 WHERE id = @id;
ROLLBACK TRANSACTION checkpoint_one;
COMMIT TRANSACTION work;
