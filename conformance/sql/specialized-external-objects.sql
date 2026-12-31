CREATE EXTERNAL DATA SOURCE lake WITH (TYPE = BLOB_STORAGE, LOCATION = 'abfss://lake@example');
CREATE EXTERNAL DATA SOURCE untyped_lake WITH (LOCATION = 'abfss://lake@example');
