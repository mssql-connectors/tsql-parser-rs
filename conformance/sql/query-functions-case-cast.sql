SELECT dbo.normalize(name), COUNT(DISTINCT id), CASE WHEN score >= 10 THEN 'high' ELSE 'low' END, CAST(score AS decimal(10,2)), TRY_CONVERT(int, source_value);
