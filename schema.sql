CREATE TABLE IF NOT EXISTS todos (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL CHECK (length(trim(title)) BETWEEN 1 AND 120),
  done INTEGER NOT NULL DEFAULT 0 CHECK (done IN (0, 1))
);
CREATE TABLE IF NOT EXISTS audit (
  id INTEGER PRIMARY KEY,
  event TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS scanner_candidates (
  id INTEGER PRIMARY KEY,
  symbol TEXT NOT NULL,
  score INTEGER NOT NULL,
  move INTEGER NOT NULL,
  market TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS scanner_clock (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  tick INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS scanner_alerts (
  tick INTEGER PRIMARY KEY,
  headline TEXT NOT NULL
);
INSERT OR IGNORE INTO scanner_clock (id) VALUES (1);
WITH RECURSIVE demo(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM demo WHERE n < 120)
INSERT OR IGNORE INTO scanner_candidates (id, symbol, score, move, market)
SELECT n, printf('SIM-%03d', n), 45 + (n * 31) % 54, (n * 13) % 41 - 20,
       CASE WHEN n % 3 = 0 THEN 'DEX' ELSE 'Major' END
FROM demo;

CREATE TABLE IF NOT EXISTS scanner_samples (
  tick INTEGER PRIMARY KEY,
  score INTEGER NOT NULL CHECK (score BETWEEN 0 AND 100)
);
WITH RECURSIVE demo(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM demo WHERE n < 60)
INSERT OR IGNORE INTO scanner_samples (tick, score)
SELECT n - 60, 42 + ((n * 7) + ((n / 9) * 11)) % 53 FROM demo
WHERE (SELECT tick FROM scanner_clock) = 0;
