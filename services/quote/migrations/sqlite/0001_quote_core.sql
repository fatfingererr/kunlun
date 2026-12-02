-- Subscriptions, subscribers, and the fetch log of kunlun-quote (SQLite).
--
-- Same tables, columns, and keys as migrations/mysql/0001_quote_core.sql. Integer columns are
-- INTEGER; SQLite compares text with the BINARY collation, which matches the utf8mb4_bin
-- identifier columns on MySQL. A subscription lasts until it is removed; there is no expiry
-- column. quote_subscription_tombstone is filled only in the local buffer file (removals made
-- while the MySQL primary was unreachable) and applied to the primary on replay.

CREATE TABLE IF NOT EXISTS quote_subscription (
  subscriber  TEXT    NOT NULL,   -- allowlisted name: order-cna, position, gateway
  market      INTEGER NOT NULL,
  symbol      TEXT    NOT NULL,
  created_us  INTEGER NOT NULL,
  updated_us  INTEGER NOT NULL,   -- last write of the row; the newer row wins on replay
  PRIMARY KEY (subscriber, market, symbol)
);

CREATE TABLE IF NOT EXISTS quote_subscriber (
  subscriber    TEXT    NOT NULL PRIMARY KEY,
  instance      INTEGER,          -- connected session; NULL while offline
  last_seen_us  INTEGER NOT NULL, -- last time a session was seen
  last_sync_us  INTEGER NOT NULL,
  updated_us    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS quote_fetch_log (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  market         INTEGER NOT NULL,
  symbol         TEXT    NOT NULL,
  source         TEXT    NOT NULL,   -- sina, file
  started_us     INTEGER NOT NULL,
  elapsed_ms     INTEGER NOT NULL,
  http_status    INTEGER NOT NULL,   -- 0 = no HTTP answer
  outcome        TEXT    NOT NULL,   -- ok, unknown, empty, anomaly, blocked
  bars_returned  INTEGER NOT NULL,
  bars_new       INTEGER NOT NULL,
  bars_changed   INTEGER NOT NULL,
  detail         TEXT
);
CREATE INDEX IF NOT EXISTS ix_quote_fetch_log_started ON quote_fetch_log (started_us);

CREATE TABLE IF NOT EXISTS quote_subscription_tombstone (
  subscriber  TEXT    NOT NULL,
  market      INTEGER NOT NULL,
  symbol      TEXT    NOT NULL,
  removed_us  INTEGER NOT NULL,
  PRIMARY KEY (subscriber, market, symbol)
);
