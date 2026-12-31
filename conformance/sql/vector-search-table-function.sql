SELECT * FROM VECTOR_SEARCH(TABLE = dbo.f(1) AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine') AS r;
