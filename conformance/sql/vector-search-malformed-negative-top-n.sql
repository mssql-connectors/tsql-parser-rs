SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine', TOP_N = -1) AS r;
