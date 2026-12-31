INSERT dbo.events(name)
OUTPUT inserted.id AS event_id
INTO dbo.event_log(event_id)
VALUES ('started');
