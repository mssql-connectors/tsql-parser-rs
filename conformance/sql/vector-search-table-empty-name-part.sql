SELECT * FROM VECTOR_SEARCH(TABLE = ..items AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine') AS r;
SELECT * FROM VECTOR_SEARCH(TABLE = s..items, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine') AS r;
