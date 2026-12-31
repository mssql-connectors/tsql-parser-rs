SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items WITH (NOLOCK) AS t, COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine') AS r;
