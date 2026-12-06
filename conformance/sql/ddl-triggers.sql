CREATE TRIGGER sales.audit_order
ON sales.[Order]
AFTER INSERT, UPDATE
AS
BEGIN
    INSERT INTO sales.order_audit(id)
    SELECT id FROM inserted;
END;
GO
CREATE TRIGGER audit_server_logon
ON ALL SERVER
FOR LOGON
AS
BEGIN
    PRINT 'logon';
END;
