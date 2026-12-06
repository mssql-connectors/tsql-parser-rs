CREATE TABLE [sales].[Order] (
    id int IDENTITY(1,1) NOT NULL CONSTRAINT pk_order PRIMARY KEY,
    amount decimal(10,2) CONSTRAINT df_amount DEFAULT (0),
    parent_id int REFERENCES sales.Parent(id) ON DELETE CASCADE,
    total AS amount + 1 PERSISTED,
    CONSTRAINT uq_order UNIQUE NONCLUSTERED (parent_id, amount DESC),
    CONSTRAINT ck_amount CHECK (amount >= 0)
);
GO
ALTER TABLE sales.[Order] ADD note varchar(100) NULL, CONSTRAINT uq_note UNIQUE (note);
ALTER TABLE sales.[Order] ALTER COLUMN note nvarchar(200) NOT NULL;
ALTER TABLE sales.[Order] ADD CONSTRAINT df_note DEFAULT ('n/a') FOR note;
ALTER TABLE sales.[Order] WITH NOCHECK CHECK CONSTRAINT ck_amount;
