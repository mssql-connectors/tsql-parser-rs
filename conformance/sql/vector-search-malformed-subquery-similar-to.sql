SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = (SELECT @qv), METRIC = 'cosine', TOP_N = 3) AS r;
