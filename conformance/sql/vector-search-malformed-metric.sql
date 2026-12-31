SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'manhattan', TOP_N = 3) AS r;
