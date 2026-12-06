CREATE TABLE sales.temporal_order (
    id int NOT NULL PRIMARY KEY,
    payload json,
    embedding vector(3, float32),
    valid_from datetime2 GENERATED ALWAYS AS ROW START,
    valid_to datetime2 GENERATED ALWAYS AS ROW END,
    PERIOD FOR SYSTEM_TIME (valid_from, valid_to)
)
WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = sales.temporal_order_history));
