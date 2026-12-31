CREATE TABLE events (
  id INTEGER PRIMARY KEY,
  customer_id INTEGER NOT NULL,
  status TEXT NOT NULL
);
WITH RECURSIVE cnt(x) AS (
  SELECT 1
  UNION ALL
  SELECT x + 1 FROM cnt WHERE x < 1500
)
INSERT INTO events (customer_id, status)
SELECT ((x - 1) % 100) + 1, CASE WHEN x % 5 = 0 THEN 'no' ELSE 'ok' END
FROM cnt;
ANALYZE;
