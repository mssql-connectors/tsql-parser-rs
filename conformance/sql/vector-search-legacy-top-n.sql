SELECT t.id, r.distance FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine', TOP_N = 10) AS r ORDER BY r.distance;
SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'dot', TOP_N = @n);
SELECT r.distance FROM VECTOR_SEARCH(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'euclidean', TOP_N = 0) r;
SELECT * FROM vector_search(TABLE = dbo.items AS t, COLUMN = embedding, SIMILAR_TO = @qv, metric = 'COSINE', top_n = 5);
