SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = t.embedding, SIMILAR_TO = @qv, METRIC = 'cosine', TOP_N = 3) AS r;
