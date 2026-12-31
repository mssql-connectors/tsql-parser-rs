SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = '[1,2,3]', METRIC = 'cosine', TOP_N = 3) AS r;
SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = NULL, METRIC = 'cosine', TOP_N = 3) AS r;
