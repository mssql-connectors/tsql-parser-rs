SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = dbo.make_vector(@qv), METRIC = 'cosine', TOP_N = 3) AS r;
