INSERT dbo.events(name)
OUTPUT inserted.id, inserted.name AS event_name
VALUES ('started');
