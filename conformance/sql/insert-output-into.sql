INSERT dbo.events(name)
OUTPUT event_id = inserted.id
INTO dbo.event_log(event_id)
VALUES ('started');
