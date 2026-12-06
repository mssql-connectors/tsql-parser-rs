SELECT * FROM dbo.sales PIVOT (SUM(amount) FOR quarter IN ([Q1],[Q2])) p; SELECT * FROM dbo.monthly UNPIVOT (amount FOR month_name IN ([Jan],[Feb])) u;
