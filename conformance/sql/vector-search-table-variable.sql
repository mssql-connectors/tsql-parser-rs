SELECT * FROM VECTOR_SEARCH(TABLE = @tv AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine') AS r;
