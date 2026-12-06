CREATE TABLE dbo.Person (id int, name varchar(40)) AS NODE;
CREATE TABLE dbo.FriendOf (
    id int,
    CONSTRAINT friend_connection CONNECTION (dbo.Person TO dbo.Person)
) AS EDGE;
SELECT p.$node_id, q.$node_id
FROM dbo.Person AS p, dbo.FriendOf AS f, dbo.Person AS q
WHERE MATCH (p-(f)->q);
