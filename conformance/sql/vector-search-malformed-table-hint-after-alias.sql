SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS t WITH (NOLOCK), COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'cosine') AS r;
