GRANT SELECT, REFERENCES (id) ON sales.[Order] TO report_user WITH GRANT OPTION;
DENY VIEW DEFINITION ON SCHEMA::sales TO report_user CASCADE;
REVOKE GRANT OPTION FOR UPDATE ON sales.[Order] FROM report_user CASCADE AS dbo;
GRANT CONNECT ON DATABASE::[sales] TO report_user;
DENY EXECUTE ON sales.record_order TO report_user;
